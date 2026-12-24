# Best-shot probe fixtures

`samples/` contains public-domain / CC0 photographs used to validate the smart
best-shot backend with real faces:

- `samples/jonny_kim_open.jpg` — one clear portrait face (public domain)
- `samples/nasa_group_21.jpg` — group photograph with multiple faces (public domain)
- `samples/closed_eyes_cc0.jpg` — closed-eyes portrait (CC0)

See `samples/SOURCES.md` for source URLs, attribution and licenses.

The synthetic unit and integration tests under `crates/` are self-contained and
do not depend on these files. To recreate the local demo, make copies/variants
with `ffmpeg` and set matching camera/time metadata with `exiftool`, then run:

```sh
pixmov /tmp/card /tmp/Events --best-shot smart --dry-run --output plain
pixmov /tmp/card /tmp/Events --best-shot basic --dry-run --output json
```

For a self-contained run with persistent logs under the destination, use:

```sh
probe/bestshot/run_eval.sh SOURCE DESTINATION
# TUI on a terminal (or JSON when stdout is not a TTY), dry-run by default.
# Add --real for an actual import; logs go to DESTINATION/pixmov-logs.
```

See `evidence/pm-01e/REPORT.md` for the recorded demo output and benchmark
results. `probe/idempotency_smoke.py` verifies two consecutive imports are
stable, and `probe/update_evidence.py --check` verifies REPORT evidence tables
against the recorded gate/coverage logs.
