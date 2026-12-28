# GitSquid changelog

## Unreleased

## 0.1.29 — 2026-12-28

### Changed

- Deleting a pushed tag now removes it locally and from the remote. GitSquid asks you to choose a remote only when several have the tag.

## 0.1.28 — 2026-12-22

### Changed

- GitSquid now checks for updates in the Bloomkin GitHub organization.

## 0.1.27 — 2026-12-22

### Changed

- In-app updates and GitHub releases now show the same notes from the GitSquid changelog. This release leaves app behavior unchanged.

## 0.1.26 — 2026-12-21

### Fixed

- With line wrapping off, split diffs keep both panes equally wide. Scrolling horizontally moves both sides together, even when one side has much longer lines.

## 0.1.25 — 2026-12-21

### Added

- Press Enter in the commit description to submit the commit.

### Fixed

- Clicking the selected file again keeps your place in the open diff.

## 0.1.24 — 2026-12-21

### Changed

- After staging or unstaging a file, the diff advances to the next file in the same section. If none remains, the diff closes and clears the selection.

### Fixed

- Only the hunk button you clicked shows progress, even when the same diff is open in multiple places.

## 0.1.23 — 2026-12-21

### Changed

- Matching local and remote branches now appear together in the commit graph and its lists of references.
- Stash and Pop now use matching tray icons with arrows pointing in opposite directions.

### Fixed

- Escape and navigation keys now follow the focused text field after you switch back to a tab.

## 0.1.22 — 2026-12-18

### Fixed

- You can keep working in other repositories while a push is in progress.

## 0.1.21 — 2026-12-18

### Fixed

- Restored missing rendering effects, standard macOS menus, and support for JPEG, GIF, and WebP images.

## 0.1.20 — 2026-12-18

### Changed

- Updated GitSquid’s underlying libraries, including the Rune UI toolkit.

## 0.1.19 — 2026-12-12

### Added

- Undo now covers applying or popping a stash when Git needs a three-way merge.

## 0.1.18 — 2026-12-11

### Changed

- Large undo snapshots now use disk space to keep memory use bounded.
- Long branch and tag lists render only the rows in view.
- Reduced memory use when browsing large diffs, commit graphs, and file blame.

## 0.1.17 — 2026-12-11

### Changed

- Pop a stash without a confirmation dialog.
- Press Enter to submit dialogs.

## 0.1.16 — 2026-12-10

### Added

- Pull updates into a branch without checking it out when Git can fast-forward it.

## 0.1.15 — 2026-12-09

### Added

- Drag repository group cards to reorder them.

### Changed

- Updated selection highlights and panel styling across Settings and dialogs.

## 0.1.14 — 2026-12-09

### Added

- Open a remote repository’s web page directly from the sidebar.

### Changed

- Hover over a sidebar section’s count to reveal its Add button.

## 0.1.13 — 2026-12-07

### Added

- Enter your GPG passphrase directly in GitSquid when signing a commit.

## 0.1.12 — 2026-12-04

### Added

- Added Ink Bloom Light and Dark themes and bundled license notices in the Mac app.

### Changed

- Notifications now stack and dismiss automatically.
- GitSquid is now the default theme, and Dracula uses its classic palette.
