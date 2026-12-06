use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStatsState,
};
use tokio::sync::Semaphore;

use super::store::{
    DownloadLayout, DownloadRequest, PayloadFile, Phase, Record, Store, VerifiedPayload,
    ensure_directory, safe_name,
};
use super::{completed_storage::CompletedStorageFactory, hook};
use crate::config::{DownloadsConfig, LibrqbitConfig};

pub(crate) const VERIFYING: &str = "Verifying existing data";
pub(crate) const CHECKING_COMPLETED: &str = "Checking completed files before seeding";
pub(crate) const SPOT_CHECKING: &str = "Spot-checking completed files";

#[derive(Clone, Debug)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
    pub speed: f64,
    pub done: bool,
    pub status: &'static str,
}

pub struct DownloadManager {
    store: Store,
    config: DownloadsConfig,
    session: Arc<Session>,
    active: Mutex<HashMap<String, u64>>,
    completed_checks: Semaphore,
    engine_state: tempfile::TempDir,
}

struct Claim<'a> {
    active: &'a Mutex<HashMap<String, u64>>,
    hash: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.active
            .lock()
            .expect("download reservation lock")
            .remove(&self.hash);
    }
}

impl DownloadManager {
    pub async fn new(engine: &LibrqbitConfig, config: DownloadsConfig) -> Result<Arc<Self>> {
        Self::with_session_options(engine, config, SessionOptions::default()).await
    }

    async fn with_session_options(
        engine: &LibrqbitConfig,
        config: DownloadsConfig,
        mut options: SessionOptions,
    ) -> Result<Arc<Self>> {
        let engine = engine.clone();
        let store_config = config.clone();
        let (store, engine_state) = tokio::task::spawn_blocking(move || -> Result<_> {
            let store = Store::open(&engine, &store_config)?;
            // The engine needs persistence to load piece maps. A fresh session database
            // leaves torrent restoration and output paths under Pirata's control.
            let engine_state = tempfile::Builder::new()
                .prefix("pirata-engine-")
                .tempdir()?;
            Ok((store, engine_state))
        })
        .await??;
        if let Some(dht) = &mut options.dht {
            dht.persistence = None;
        }
        options.fastresume = true;
        options.persistence = Some(SessionPersistenceConfig::Json {
            folder: Some(engine_state.path().to_owned()),
        });
        let session = Session::new_with_opts(store.layout.incomplete.clone(), options)
            .await
            .context("could not initialize the torrent engine")?;
        Ok(Arc::new(Self {
            store,
            config,
            session,
            active: Mutex::new(HashMap::new()),
            completed_checks: Semaphore::new(1),
            engine_state,
        }))
    }

    pub fn layout(&self) -> &DownloadLayout {
        &self.store.layout
    }

    pub fn resumable(&self) -> Result<Vec<DownloadRequest>> {
        Ok(self
            .store
            .records()?
            .into_iter()
            .filter(|record| {
                record.phase != Phase::Completed
                    || self
                        .store
                        .validate_payload(record, &self.store.destination(record), true)
                        .is_ok()
            })
            .map(|record| record.request())
            .collect())
    }

    pub(crate) async fn remove_completed(&self, id: &str) -> Result<()> {
        let records = self.store.records()?;
        let mut matches = records.iter().filter(|record| record.id == id);
        let record = matches.next().context("download record not found")?;
        if matches.next().is_some() || record.phase != Phase::Completed {
            bail!("expected one completed download record");
        }
        let hash = record.info_hash.clone();
        {
            let mut active = self.active.lock().expect("download reservation lock");
            if active.contains_key(&hash) {
                bail!("this torrent is still active in Pirata");
            }
            active.insert(hash.clone(), 0);
        }
        let _claim = Claim {
            active: &self.active,
            hash,
        };
        self.detach(record).await?;
        self.store.forget(record)
    }

    pub async fn shutdown(&self) {
        self.session.stop().await;
    }

    pub async fn download(
        &self,
        request: DownloadRequest,
        mut progress: impl FnMut(DownloadProgress) + Send,
    ) -> Result<PathBuf> {
        let hash = super::store::magnet_hash(&request.magnet)?;
        {
            let mut active = self.active.lock().expect("download reservation lock");
            if active.contains_key(&hash) {
                bail!("this torrent is already active in Pirata");
            }
            active.insert(hash.clone(), 0);
        }
        let claim = Claim {
            active: &self.active,
            hash,
        };
        let mut record = self.store.begin(&request)?;
        self.detach(&record).await?;
        progress(DownloadProgress {
            downloaded: 0,
            total: if record.files.is_empty() {
                request.expected_bytes
            } else {
                record.payload_bytes()
            },
            speed: 0.0,
            done: false,
            status: if record.phase == Phase::Completed {
                CHECKING_COMPLETED
            } else {
                "Resolving metadata"
            },
        });

        let cancelled = self.session.cancellation_token();
        let mut completed = None;
        let mut report = |update: DownloadProgress| {
            if update.done {
                completed = Some(update);
            } else {
                progress(update);
            }
        };
        let result = tokio::select! {
            result = self.run(&mut record, &mut report) => result,
            _ = cancelled.cancelled() => bail!("download paused; run `pirata resume` or reopen the TUI to continue"),
        };
        drop(claim);
        if let Some(update) = completed {
            progress(update);
        }
        result
    }

    async fn run(
        &self,
        record: &mut Record,
        progress: &mut (impl FnMut(DownloadProgress) + Send),
    ) -> Result<PathBuf> {
        if record.phase == Phase::Completed {
            let destination = self.store.destination(record);
            self.store.validate_payload(record, &destination, true)
                .context("completed files are missing or changed; they will not be downloaded again automatically")?;
            // Keep engine initialization slots available for unfinished downloads.
            let permit = match self.completed_checks.try_acquire() {
                Ok(permit) => permit,
                Err(_) => {
                    progress(DownloadProgress {
                        downloaded: 0,
                        total: record.payload_bytes(),
                        speed: 0.0,
                        done: false,
                        status: "Queued to check completed files",
                    });
                    self.completed_checks.acquire().await?
                }
            };
            let handle = self
                .verify_completed(record, &destination, progress)
                .await?;
            drop(permit);
            if !handle.stats().finished {
                bail!(
                    "completed files failed verification at {}; existing data was retained",
                    destination.display()
                );
            }
            self.store.cleanup_source(record)?;
            self.session.unpause(&handle).await?;
            return self
                .finish(record, handle.stats().total_bytes, progress)
                .await;
        }

        let source = self.store.source(record);
        fs::create_dir_all(&source)?;
        ensure_directory(&source)?;
        let metadata = if self.store.torrent_path(record).try_exists()? {
            AddTorrent::from_bytes(fs::read(self.store.torrent_path(record))?)
        } else {
            AddTorrent::from_url(record.magnet.clone())
        };
        let metadata = self
            .session
            .add_torrent(
                metadata,
                Some(AddTorrentOptions {
                    list_only: true,
                    ..AddTorrentOptions::default()
                }),
            )
            .await?;
        let AddTorrentResponse::ListOnly(metadata) = metadata else {
            bail!("torrent metadata lookup returned an active torrent");
        };
        if metadata.info_hash.as_string() != record.info_hash {
            bail!("saved torrent metadata does not match its download record");
        }
        let total = metadata
            .info
            .iter_file_lengths()
            .try_fold(0u64, |sum, length| {
                sum.checked_add(length).context("torrent size overflow")
            })?;
        if record.phase == Phase::Downloading
            && let Some(name) = metadata
                .info
                .info()
                .name
                .as_ref()
                .and_then(|name| std::str::from_utf8(name.as_ref()).ok())
        {
            record.name = name.to_owned();
            record.destination = record
                .destination
                .parent()
                .context("completed path has no parent")?
                .join(format!("{} [{}]", safe_name(name), record.info_hash));
        }
        self.store.save_torrent(record, &metadata.torrent_bytes)?;
        record.files = metadata
            .info
            .iter_file_details()
            .filter(|file| !file.attrs().padding)
            .map(|file| PayloadFile {
                path: file.filename.to_pathbuf(),
                len: file.len,
            })
            .collect();
        self.store.save(record)?;
        if fs::read_dir(&source)?.next().is_none() {
            self.reserve(record, total)?;
        }
        progress(DownloadProgress {
            downloaded: 0,
            total,
            speed: 0.0,
            done: false,
            status: VERIFYING,
        });
        let handle = self
            .attach(
                record,
                &source,
                Some(metadata.seen_peers),
                VERIFYING,
                progress,
            )
            .await?;
        if !handle.stats().finished {
            self.reserve(
                record,
                handle
                    .stats()
                    .total_bytes
                    .saturating_sub(handle.stats().progress_bytes),
            )?;
            self.session.unpause(&handle).await?;
        }

        let mut interval = tokio::time::interval(Duration::from_millis(500));
        let mut last_tick = tokio::time::Instant::now();
        let mut last_bytes = handle.stats().progress_bytes;
        loop {
            interval.tick().await;
            let stats = handle.stats();
            if let Some(error) = stats.error {
                bail!("torrent engine: {error}");
            }
            let now = tokio::time::Instant::now();
            let speed = stats.progress_bytes.saturating_sub(last_bytes) as f64
                / now.duration_since(last_tick).as_secs_f64().max(0.001);
            last_bytes = stats.progress_bytes;
            last_tick = now;
            self.active
                .lock()
                .expect("download reservation lock")
                .insert(
                    record.info_hash.clone(),
                    stats.total_bytes.saturating_sub(stats.progress_bytes),
                );
            progress(DownloadProgress {
                downloaded: stats.progress_bytes,
                total: stats.total_bytes,
                speed,
                done: false,
                status: if stats.finished {
                    "Finalizing"
                } else {
                    "Downloading"
                },
            });
            if stats.finished {
                break;
            }
            if let Err(error) = self.check_free_space(&source, 0) {
                self.session.pause(&handle).await?;
                bail!(
                    "download paused: {error}. Free space and run `pirata resume` or retry in the TUI"
                );
            }
        }

        if !handle.is_paused() {
            self.session.pause(&handle).await?;
        }
        self.session.delete(handle.id().into(), false).await?;
        drop(handle);
        let destination = self.store.promote(record)?;
        let completed = self
            .verify_completed(record, &destination, progress)
            .await?;
        if !completed.stats().finished {
            bail!(
                "promoted files failed verification; incomplete data was retained at {}",
                source.display()
            );
        }
        self.store.complete(record)?;
        self.session.unpause(&completed).await?;
        self.finish(record, total, progress).await
    }

    async fn verify_completed(
        &self,
        record: &mut Record,
        folder: &Path,
        progress: &mut (impl FnMut(DownloadProgress) + Send),
    ) -> Result<Arc<ManagedTorrent>> {
        let mut before = self.store.fingerprint(record, folder).ok();
        let bitfield = self
            .engine_state
            .path()
            .join(format!("{}.bitv", record.info_hash));
        if let Some(saved) = &record.verified
            && before.as_ref() == Some(&saved.files)
            && !saved.pieces.is_empty()
        {
            fs::write(&bitfield, &saved.pieces)?;
            progress(DownloadProgress {
                downloaded: 0,
                total: record.payload_bytes(),
                speed: 0.0,
                done: false,
                status: SPOT_CHECKING,
            });
            if let Ok(handle) = self
                .attach(record, folder, None, SPOT_CHECKING, progress)
                .await
                && handle.stats().finished
                && self.store.fingerprint(record, folder).ok() == before
            {
                return Ok(handle);
            }
            self.detach(record).await?;
            before = self.store.fingerprint(record, folder).ok();
        }
        match fs::remove_file(&bitfield) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        progress(DownloadProgress {
            downloaded: 0,
            total: record.payload_bytes(),
            speed: 0.0,
            done: false,
            status: CHECKING_COMPLETED,
        });
        let handle = self
            .attach(record, folder, None, CHECKING_COMPLETED, progress)
            .await?;
        if handle.stats().finished
            && let Some(files) = before
        {
            if self.store.fingerprint(record, folder)? != files {
                bail!("completed files changed during verification");
            }
            if let Ok(pieces) = fs::read(&bitfield) {
                record.verified = Some(VerifiedPayload { files, pieces });
                if record.phase == Phase::Completed {
                    self.store.save(record)?;
                }
            }
        }
        Ok(handle)
    }

    async fn attach(
        &self,
        record: &Record,
        folder: &Path,
        peers: Option<Vec<std::net::SocketAddr>>,
        status: &'static str,
        progress: &mut (impl FnMut(DownloadProgress) + Send),
    ) -> Result<Arc<ManagedTorrent>> {
        ensure_directory(folder)?;
        let completed = folder == record.destination;
        self.store.validate_payload(record, folder, completed)?;
        let bytes = fs::read(self.store.torrent_path(record))?;
        let handle = self
            .session
            .add_torrent(
                AddTorrent::from_bytes(bytes),
                Some(AddTorrentOptions {
                    paused: true,
                    // Only directories owned by this hash's durable record are ever resumed.
                    overwrite: true,
                    output_folder: Some(
                        folder
                            .to_str()
                            .context("download path is not valid UTF-8")?
                            .to_owned(),
                    ),
                    initial_peers: peers,
                    storage_factory: completed.then(|| {
                        Box::new(CompletedStorageFactory(folder.to_owned()))
                            as librqbit::storage::BoxStorageFactory
                    }),
                    ..AddTorrentOptions::default()
                }),
            )
            .await?
            .into_handle()
            .context("torrent engine returned no download handle")?;
        {
            let initialized = handle.wait_until_initialized();
            let mut ticks = tokio::time::interval(Duration::from_millis(500));
            tokio::pin!(initialized);
            loop {
                tokio::select! {
                    biased;
                    result = &mut initialized => {
                        result?;
                        break;
                    }
                    _ = ticks.tick() => {
                        let stats = handle.stats();
                        if matches!(stats.state, TorrentStatsState::Initializing { .. }) {
                            progress(DownloadProgress {
                                downloaded: stats.progress_bytes,
                                total: stats.total_bytes,
                                speed: 0.0,
                                done: false,
                                status,
                            });
                        }
                    }
                }
            }
        }
        Ok(handle)
    }

    async fn detach(&self, record: &Record) -> Result<()> {
        let id = librqbit::api::TorrentIdOrHash::parse(&record.info_hash)?;
        if let Some(handle) = self.session.get(id) {
            self.session.delete(handle.id().into(), false).await?;
        }
        Ok(())
    }

    async fn finish(
        &self,
        record: &mut Record,
        total: u64,
        progress: &mut (impl FnMut(DownloadProgress) + Send),
    ) -> Result<PathBuf> {
        let destination = self.store.destination(record);
        if !record.hook_done {
            progress(DownloadProgress {
                downloaded: total,
                total,
                speed: 0.0,
                done: false,
                status: "Running completion hook",
            });
            hook::run(&self.config, record, &destination).await
                .with_context(|| format!("download is complete at {}, but its completion hook failed; retry with `pirata resume`", destination.display()))?;
            record.hook_done = true;
            self.store.save(record)?;
        }
        progress(DownloadProgress {
            downloaded: total,
            total,
            speed: 0.0,
            done: true,
            status: "Completed",
        });
        Ok(destination)
    }

    fn reserve(&self, record: &Record, required: u64) -> Result<()> {
        let mut active = self.active.lock().expect("download reservation lock");
        let reserved = active
            .iter()
            .filter(|(hash, _)| *hash != &record.info_hash)
            .fold(required, |total, (_, bytes)| total.saturating_add(*bytes));
        self.check_free_space(&self.store.source(record), reserved)?;
        active.insert(record.info_hash.clone(), required);
        Ok(())
    }

    fn check_free_space(&self, path: &Path, required: u64) -> Result<()> {
        check_space(
            fs2::available_space(path)?,
            fs2::total_space(path)?,
            required,
            &self.config,
        )
    }
}

fn check_space(available: u64, total: u64, required: u64, config: &DownloadsConfig) -> Result<()> {
    let percent = (u128::from(total) * u128::from(config.min_free_space_percent) / 100) as u64;
    let reserve = config.min_free_space_bytes.max(percent);
    if u128::from(available) < u128::from(required) + u128::from(reserve) {
        bail!(
            "not enough free space: {} available, {} needed for active downloads plus {} reserved; free space and retry with `pirata resume`",
            crate::util::format_size(available),
            crate::util::format_size(required),
            crate::util::format_size(reserve)
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
