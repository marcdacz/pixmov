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

See `evidence/pm-01e/REPORT.md` for the recorded demo output and benchmark
results.
