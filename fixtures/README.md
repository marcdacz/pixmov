# Test fixtures

Synthetic media fixtures used by the integration tests and optional validation
scripts. They are small, deterministic, and contain real container formats
generated with `ffmpeg`, macOS `sips`, and `exiftool`.

- `formats/` — capture-date and legacy format matrix (28 files); regenerate with
  `python3 fixtures/generate_formats.py`.
- `bursts/` — explicit and inferred burst/similar-photo fixtures; regenerate
  with `python3 fixtures/generate_bursts.py`.
- `worked_import/` — end-to-end worked-import scenario card and destination;
  regenerate with `python3 fixtures/generate_worked_import.py`.
- `bestshot/` — public-domain/CC0 sample photographs for smart best-shot tests;
  see [`bestshot/SOURCES.md`](bestshot/SOURCES.md).

The generators require `ffmpeg`, macOS `sips`, and `exiftool`. The fixture
directories are checked in so `cargo test --workspace` does not require the
generators to run first.
