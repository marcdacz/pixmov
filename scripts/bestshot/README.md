# Best-shot evaluation

`fixtures/bestshot/` contains public-domain / CC0 photographs used to validate
the smart best-shot backend with real faces:

- `fixtures/bestshot/jonny_kim_open.jpg` — one clear portrait face (public domain)
- `fixtures/bestshot/nasa_group_21.jpg` — group photograph with multiple faces (public domain)
- `fixtures/bestshot/closed_eyes_cc0.jpg` — closed-eyes portrait (CC0)

See `fixtures/bestshot/SOURCES.md` for source URLs, attribution and licenses.

The synthetic unit and integration tests under `crates/` are self-contained and
do not depend on these files. To recreate the local demo, make copies/variants
with `ffmpeg` and set matching camera/time metadata with `exiftool`, then run:

```sh
pixmov /tmp/card /tmp/Events --best-shot smart --dry-run --output plain
pixmov /tmp/card /tmp/Events --best-shot basic --dry-run --output json
```

For a self-contained run with persistent logs under the destination, use:

```sh
scripts/bestshot/run_eval.sh SOURCE DESTINATION
# TUI on a terminal (or JSON when stdout is not a TTY), dry-run by default.
# Add --real for an actual import; logs go to DESTINATION/pixmov-logs.
```

`scripts/idempotency_smoke.py` verifies two consecutive imports are stable, and
`scripts/bestshot/benchmark_bestshot.py` prints basic vs smart timing/RSS results.
