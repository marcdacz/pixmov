# Optional camera RAW samples

Large real camera RAW samples are **not committed** to this repository. They
are CC0 1.0 public-domain files from [raw.pixls.us](https://raw.pixls.us/),
mirrored with SHA-256 checksums in the
[tellodaniel/revelraw-sample-raw-files](https://github.com/tellodaniel/revelraw-sample-raw-files/releases/tag/v1)
GitHub release.

The raw files in this directory are git-ignored so the repository stays small.
Fetch and verify the full spike set with:

```sh
scripts/fetch_raw_samples.sh
```

The sample set covers NEF, NRW, CR2, CR3, CRW, ARW, SR2, SRF, RAF, ORF and RW2
(plus DNG). `cargo test -p pixmov-cli --test raw_formats` validates them when
present. Set `PIXMOV_RAW_SAMPLES=/path/to/dir` to use another location.

## Committed subset

`subset/` contains a small representative set of real CC0 samples covering the
most common camera RAW families: Nikon NEF, Canon CR2 and CR3, Sony ARW and
Fujifilm RAF. These files are committed so the real-format test always has
baseline coverage. Their source URLs are listed in `subset/SHA256SUMS.txt`.
