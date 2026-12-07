# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [0.3.1] - 2026-12-07

- Open Search and Trending while the download engine starts and restores saved downloads.

## [0.3.0] - 2026-12-06

- Update Rust dependencies, including the fix for the yanked pin-project-lite release.

- Hide XXX torrents in Search and Trending by default and add a toggle to show them.

- Choose Completed or a configured destination before starting a download in the TUI.

- Add mouse navigation to the terminal UI.
- Place the Search and Trending tabs beside the search box.
- Enable download shortcuts when scrolling results and show download failures in the status line.
- Show separate active and completed download counts.
- Remove completed downloads from the list with Backspace or Delete while keeping their files.
- Keep the Downloads pane focused after removing an entry.
- Show when completed files are checked before seeding and limit transfer counters to the downloading phase.
- Left-align download rows and show the newest entries first.
- Press `x` in the Downloads pane to clear completed entries while keeping their files.
- Show the percentage checked during local verification and display transfer speeds per second.
- Check restored completed downloads one at a time so unfinished downloads can initialize alongside them.
- Open the TUI on Trending when launched without a search query.
- Color download rows by status and fit longer names while keeping transfer details visible.
- Align download counters, speed, and status on the right.
- Show downloads in a table styled like Search and Trending.
- Show known download sizes during verification and mark unavailable transfer values with dashes.
- Reuse verified piece maps to spot-check unchanged completed downloads before seeding.
- Bound the wait for blocking torrent-engine tasks after session shutdown.
- Stop the terminal input reader before restoring the terminal on quit.

## [0.2.0] - 2026-11-01

### 🚀 Features

- Add live Trending Today view to TUI ([#3](https://github.com/cesarferreira/pirata/issues/3))
- Add resumable download lifecycle

### 🐛 Bug Fixes

- Install assembler for Windows release builds

### 💼 Other

- Keep browsing while downloading and improve TUI navigation
- Revamped app
- Tweak
- Sure thing

### 📚 Documentation

- Add release changelog

### ⚙️ Miscellaneous Tasks

- Publish prebuilt binaries for supported platforms
- Limit builds to Linux
## [0.1.1] - 2026-08-09

### 🚀 Features

- Rename project to pirata
- Persist download history in tui

### 🐛 Bug Fixes

- Export download history module

### 💼 Other

- Initial pirate-ctl implementation
- Picker
- V1
- New stuff
- Tui
- More optimizations
- More optimizations
- Aria2
- Aria2c working properly
- Improve TUI
- Updated readme
- Add README screenshot for pirate-ctl UI
- New screenshot
- Stabilize TUI download progress badges
- Cool shit
- Reduce TUI download overhead for parallel aria2 runs
- Simplified tui
- Show live status and meta badge in downloads tab
- Fix TUI aria2 downloads stuck at meta with no ETA.
- Show live download ETA in the TUI and fix aria2 PTY wiring.
- Simplify active download rows in the TUI.
- Makefile
- Add crates.io package metadata and MIT license.
- New header

### 📚 Documentation

- Improve README quick-start
