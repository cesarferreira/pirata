use std::any::TypeId;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, ensure};
use librqbit::storage::filesystem::FilesystemStorageFactory;
use librqbit::storage::{BoxStorageFactory, StorageFactory, TorrentStorage};
use librqbit::{ManagedTorrentShared, TorrentMetadata};

#[derive(Clone)]
pub(super) struct CompletedStorageFactory(pub PathBuf);

impl StorageFactory for CompletedStorageFactory {
    type Storage = Box<dyn TorrentStorage>;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> Result<Self::Storage> {
        Ok(Box::new(CompletedStorage {
            storage: Box::new(FilesystemStorageFactory::default().create(shared, metadata)?),
            paths: metadata
                .file_infos
                .iter()
                .map(|file| self.0.join(&file.relative_filename))
                .collect(),
        }))
    }

    fn is_type_id(&self, type_id: TypeId) -> bool {
        // The engine's JSON backend admits filesystem storage. This wrapper
        // uses the same path layout and only restricts writes to completed files.
        type_id == TypeId::of::<FilesystemStorageFactory>()
    }

    fn clone_box(&self) -> BoxStorageFactory {
        Box::new(self.clone())
    }
}

struct CompletedStorage {
    storage: Box<dyn TorrentStorage>,
    paths: Arc<[PathBuf]>,
}

impl TorrentStorage for CompletedStorage {
    fn init(&mut self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> Result<()> {
        self.storage.init(shared, metadata)
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.storage.pread_exact(file_id, offset, buf)
    }

    fn pwrite_all(&self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        anyhow::bail!("completed torrent files are read-only")
    }

    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        anyhow::bail!("completed torrent files are read-only")
    }

    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        anyhow::bail!("completed torrent directories are read-only")
    }

    fn ensure_file_length(&self, file_id: usize, length: u64) -> Result<()> {
        // librqbit calls this even for pre-existing files of the correct size.
        // Avoid ftruncate, which can update mtime without changing the data.
        let metadata = std::fs::symlink_metadata(&self.paths[file_id])?;
        ensure!(
            metadata.is_file() && metadata.len() == length,
            "completed file changed during verification"
        );
        Ok(())
    }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            storage: self.storage.take()?,
            paths: self.paths.clone(),
        }))
    }
}
