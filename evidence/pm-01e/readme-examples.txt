=== custom --folder-format / --file-format (dry-run, plan example)
PLAN a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09 07.36.11.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09 07.36.11.jpg
PLAN b/IMG_0002.jpg -> 2012/09_Sep/2012-09-09 07.36.11__2.jpg [exif-original]
PLAN b/clip.MOV -> 2012/09_Sep/2012-09-09 07.36.11.mov [quicktime-keys]
SKIP b/old.mp4 [duplicate] -> misc/archived.mp4
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
Status: completed
Scanned: 7  Transferred: 0  Would transfer: 3
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Bursts: 0
Similar: 0
Failed: 0  Run errors: 0
Bytes transferred: 0  Bytes planned: 17000
Elapsed: 0.413s
Index diagnostics
Destination media paths inspected: 1
Cached digests reused during refresh: 0
Destination digests newly computed: 1
Source payload bytes read for preflight hashing: 28000
Destination payload bytes read for duplicate hashing: 8000
Strict comparison bytes read from destination: 0
New copy verification bytes read: 0
Elapsed (index refresh): 0.000s
Elapsed (duplicate detection): 0.000s
Elapsed (metadata extraction): 0.412s
Elapsed (transfer): 0.000s
exit=0

=== pixmov.conf example + --log-level issues report
PLAN a/IMG_0001.JPG -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
PLAN b/IMG_0002.jpg -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11__2.jpg [exif-original]
PLAN b/clip.MOV -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.mov [quicktime-keys]
SKIP b/old.mp4 [duplicate] -> misc/archived.mp4
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
Status: completed
Scanned: 7  Transferred: 0  Would transfer: 3
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Bursts: 0
Similar: 0
Failed: 0  Run errors: 0
Bytes transferred: 0  Bytes planned: 17000
Elapsed: 0.414s
Index diagnostics
Destination media paths inspected: 1
Cached digests reused during refresh: 0
Destination digests newly computed: 1
Source payload bytes read for preflight hashing: 28000
Destination payload bytes read for duplicate hashing: 8000
Strict comparison bytes read from destination: 0
New copy verification bytes read: 0
Elapsed (index refresh): 0.000s
Elapsed (duplicate detection): 0.000s
Elapsed (metadata extraction): 0.413s
Elapsed (transfer): 0.000s
exit=0
--- ./import.log
Pixmov report
dry-run
Log level: issues
Start: 2026-12-23T16:34:04Z
Source: /private/var/folders/ps/dtb0chj54zgb9kd188dxny680000gn/T/pixmov-examples-HrfeEk/camera-card
Destination: /private/var/folders/ps/dtb0chj54zgb9kd188dxny680000gn/T/pixmov-examples-HrfeEk/Events
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg
SKIP b/old.mp4 [duplicate] -> misc/archived.mp4
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
End: 2026-12-23T16:34:04Z
Status: completed
Scanned: 7  Transferred: 0  Would transfer: 3
Duplicates: 2  Unsupported: 1  Missing date: 1  Special: 0
Bursts: 0
Similar: 0
Failed: 0  Run errors: 0
Bytes transferred: 0  Bytes planned: 17000
Elapsed: 0.414s
Index diagnostics
Destination media paths inspected: 1
Cached digests reused during refresh: 0
Destination digests newly computed: 1
Source payload bytes read for preflight hashing: 28000
Destination payload bytes read for duplicate hashing: 8000
Strict comparison bytes read from destination: 0
New copy verification bytes read: 0
Elapsed (index refresh): 0.000s
Elapsed (duplicate detection): 0.000s
Elapsed (metadata extraction): 0.413s
Elapsed (transfer): 0.000s

=== complete --template override (dry-run)
PLAN a/IMG_0001.JPG -> 2012/2012.jpg [exif-original]
SKIP b/IMG_0001-copy.jpg [duplicate] -> 2012/2012.jpg
PLAN b/IMG_0002.jpg -> 2012/2012__2.jpg [exif-original]
PLAN b/clip.MOV -> 2012/2012.mov [quicktime-keys]
SKIP b/old.mp4 [duplicate] -> misc/archived.mp4
SKIP notes.txt [unsupported]
SKIP unknown.png [missing-date]
Status: completed
exit=0

=== --missing-date mtime example (dry-run, unknown.png becomes planned)
PLAN unknown.png -> 033404.png [mtime-local]
exit=0

=== default missing-date policy (local mtime fallback) on an undated PNG
PLAN unknown.png -> 2014-05-13 16.53.20.png [mtime-local]
exit=0
