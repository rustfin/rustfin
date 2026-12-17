## Every clip by every route at phone speed

Each clip played in full (12 s). `*` marks the route the device test picked. Long tasks are main-thread tasks over 50 ms: count, total, longest. Code is the scripts and WASM the page downloaded, gzipped, and when the last one finished.

| Profile | Clip | Route | Plays | Sound | First frame | Dropped / shown | Keeps up | Long tasks | Browser CPU | Code |
|---|---|---|---|---|---|---|---|---|---|---|
| whole browser capped at 24% of one core, Slow 4G for code | mkv-h264-dts.mkv | native | yes | no | 223 ms | 2 / 358 | yes | 1, 180 ms, 180 ms | 9% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-h264-dts.mkv | remux * | yes | yes | 5698 ms | 3 / 357 | yes | 5, 438 ms, 141 ms | 10% | 627 KB, 3.2 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-h264-dts.mkv | webcodecs | yes | yes | 3719 ms | 0 / 360 | no | 8, 671 ms, 159 ms | 17% | 627 KB, 3.2 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | native | no | no | - | 0 / 0 | - | 0, 0 ms, 0 ms | - | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | remux | no | no | - | - / - | - | 1, 101 ms, 101 ms | - | 499 KB, 2.4 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | webcodecs | no | no | - | - / - | - | 0, 0 ms, 0 ms | - | 499 KB, 2.4 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | libmedia | no | no | - | - / - | - | 3, 299 ms, 130 ms | - | 1051 KB, 2.6 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-av1-opus.mkv | native * | yes | yes | 305 ms | 21 / 339 | no | 1, 250 ms, 250 ms | 16% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-av1-opus.mkv | remux | yes | yes | 729 ms | 6 / 354 | no | 4, 326 ms, 89 ms | 16% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mkv-av1-opus.mkv | webcodecs | yes | yes | 500 ms | 268 / 1 | no | 78, 4763 ms, 120 ms | 23% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mp4-h264-aac.mp4 | native * | yes | yes | 240 ms | 0 / 360 | yes | 1, 68 ms, 68 ms | 10% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mp4-h264-aac.mp4 | remux | yes | yes | 541 ms | 0 / 360 | yes | 3, 290 ms, 130 ms | 9% | 172 KB, 1.5 s |
| whole browser capped at 24% of one core, Slow 4G for code | mp4-h264-aac.mp4 | webcodecs | yes | yes | 400 ms | 0 / 360 | yes | 1, 80 ms, 80 ms | 19% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mkv-h264-dts.mkv | native | yes | no | 563 ms | 9 / 351 | no | 2, 302 ms, 235 ms | 105% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mkv-h264-dts.mkv | remux * | yes | yes | 5601 ms | 0 / 360 | yes | 6, 732 ms, 346 ms | 106% | 627 KB, 3.2 s |
| CPU 15.72x (low), Slow 4G for code | mkv-h264-dts.mkv | webcodecs | yes | yes | 3812 ms | 300 / 1 | no | 4, 509 ms, 296 ms | 108% | 627 KB, 3.2 s |
| CPU 15.72x (low), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | native | no | no | - | 0 / 0 | - | 1, 65 ms, 65 ms | - | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | remux | no | no | - | - / - | - | 3, 388 ms, 264 ms | - | 499 KB, 2.4 s |
| CPU 15.72x (low), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | webcodecs | no | no | - | - / - | - | 1, 72 ms, 72 ms | - | 499 KB, 2.4 s |
| CPU 15.72x (low), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | libmedia | yes | yes | 8805 ms | 0 / 288 | yes | 4, 390 ms, 198 ms | 310% | 1051 KB, 2.6 s |
| CPU 15.72x (low), Slow 4G for code | mkv-av1-opus.mkv | native * | yes | yes | 759 ms | 0 / 360 | yes | 2, 423 ms, 359 ms | 116% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mkv-av1-opus.mkv | remux | yes | yes | 1058 ms | 0 / 360 | yes | 6, 693 ms, 152 ms | 111% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mkv-av1-opus.mkv | webcodecs | yes | yes | 627 ms | 220 / 1 | no | 19, 1722 ms, 575 ms | 118% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mp4-h264-aac.mp4 | native * | yes | yes | 548 ms | 6 / 354 | no | 2, 288 ms, 206 ms | 106% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mp4-h264-aac.mp4 | remux | yes | yes | 793 ms | 0 / 360 | yes | 2, 426 ms, 299 ms | 105% | 172 KB, 1.5 s |
| CPU 15.72x (low), Slow 4G for code | mp4-h264-aac.mp4 | webcodecs | yes | yes | 467 ms | 293 / 6 | no | 3, 481 ms, 260 ms | 109% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-h264-dts.mkv | native | yes | no | 79 ms | 0 / 360 | yes | 1, 63 ms, 63 ms | 89% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-h264-dts.mkv | remux * | yes | yes | 3794 ms | 0 / 360 | yes | 1, 90 ms, 90 ms | 91% | 627 KB, 3.1 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-h264-dts.mkv | webcodecs | yes | yes | 3551 ms | 0 / 360 | yes | 1, 80 ms, 80 ms | 98% | 627 KB, 3.2 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | native | no | no | - | 0 / 0 | - | 0, 0 ms, 0 ms | - | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | remux | no | no | - | - / - | - | 1, 108 ms, 108 ms | - | 499 KB, 2.4 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | webcodecs | no | no | - | - / - | - | 0, 0 ms, 0 ms | - | 499 KB, 2.4 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-hevc10-hdr10-ac3.mkv | libmedia | yes | yes | 8221 ms | 0 / 288 | yes | 1, 69 ms, 69 ms | 296% | 1051 KB, 2.6 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-av1-opus.mkv | native * | yes | yes | 63 ms | 0 / 360 | yes | 1, 91 ms, 91 ms | 98% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-av1-opus.mkv | remux | yes | yes | 263 ms | 0 / 360 | yes | 0, 0 ms, 0 ms | 95% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mkv-av1-opus.mkv | webcodecs | yes | yes | 391 ms | 0 / 360 | yes | 1, 90 ms, 90 ms | 119% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mp4-h264-aac.mp4 | native * | yes | yes | 64 ms | 0 / 360 | yes | 0, 0 ms, 0 ms | 89% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mp4-h264-aac.mp4 | remux | yes | yes | 227 ms | 0 / 360 | yes | 1, 81 ms, 81 ms | 89% | 172 KB, 1.5 s |
| CPU 4.17x (mid), Slow 4G for code | mp4-h264-aac.mp4 | webcodecs | yes | yes | 350 ms | 0 / 360 | yes | 0, 0 ms, 0 ms | 97% | 172 KB, 1.5 s |

## Player code on Slow 4G

| Profile | File | Gzipped | Time |
|---|---|---|---|
| whole browser capped at 24% of one core, Slow 4G for code | probe-page.js | 2 KB | 610 ms |
| whole browser capped at 24% of one core, Slow 4G for code | player-page.js | 172 KB | 1541 ms |
| whole browser capped at 24% of one core, Slow 4G for code | mediabunny-ac3.js | 326 KB | 2424 ms |
| whole browser capped at 24% of one core, Slow 4G for code | mediabunny-dts.js | 455 KB | 3159 ms |
| whole browser capped at 24% of one core, Slow 4G for code | avplayer.js | 159 KB | 1483 ms |
| whole browser capped at 24% of one core, Slow 4G for code | 573.avplayer.js | 14 KB | 1 ms |
| whole browser capped at 24% of one core, Slow 4G for code | hevc-simd.wasm | 364 KB | 2634 ms |
| whole browser capped at 24% of one core, Slow 4G for code | ac3-simd.wasm | 220 KB | 1827 ms |
| whole browser capped at 24% of one core, Slow 4G for code | resample-simd.wasm | 99 KB | 1131 ms |
| whole browser capped at 24% of one core, Slow 4G for code | stretchpitch-simd.wasm | 23 KB | 692 ms |
| CPU 15.72x (low), Slow 4G for code | probe-page.js | 2 KB | 580 ms |
| CPU 15.72x (low), Slow 4G for code | player-page.js | 172 KB | 1544 ms |
| CPU 15.72x (low), Slow 4G for code | mediabunny-ac3.js | 326 KB | 2420 ms |
| CPU 15.72x (low), Slow 4G for code | mediabunny-dts.js | 455 KB | 3152 ms |
| CPU 15.72x (low), Slow 4G for code | avplayer.js | 159 KB | 1486 ms |
| CPU 15.72x (low), Slow 4G for code | 573.avplayer.js | 14 KB | 3 ms |
| CPU 15.72x (low), Slow 4G for code | hevc-simd.wasm | 364 KB | 2637 ms |
| CPU 15.72x (low), Slow 4G for code | ac3-simd.wasm | 220 KB | 1820 ms |
| CPU 15.72x (low), Slow 4G for code | resample-simd.wasm | 99 KB | 1123 ms |
| CPU 15.72x (low), Slow 4G for code | stretchpitch-simd.wasm | 23 KB | 696 ms |
| CPU 4.17x (mid), Slow 4G for everything | probe-page.js | 2 KB | 579 ms |
| CPU 4.17x (mid), Slow 4G for everything | player-page.js | 172 KB | 1540 ms |
| CPU 4.17x (mid), Slow 4G for everything | mediabunny-ac3.js | 326 KB | 4266 ms |
| CPU 4.17x (mid), Slow 4G for everything | mediabunny-dts.js | 455 KB | 5214 ms |
| CPU 4.17x (mid), Slow 4G for code | probe-page.js | 2 KB | 580 ms |
| CPU 4.17x (mid), Slow 4G for code | player-page.js | 172 KB | 1548 ms |
| CPU 4.17x (mid), Slow 4G for code | mediabunny-ac3.js | 326 KB | 2422 ms |
| CPU 4.17x (mid), Slow 4G for code | mediabunny-dts.js | 455 KB | 3153 ms |
| CPU 4.17x (mid), Slow 4G for code | avplayer.js | 159 KB | 1477 ms |
| CPU 4.17x (mid), Slow 4G for code | 573.avplayer.js | 14 KB | 2 ms |
| CPU 4.17x (mid), Slow 4G for code | hevc-simd.wasm | 364 KB | 2639 ms |
| CPU 4.17x (mid), Slow 4G for code | ac3-simd.wasm | 220 KB | 1816 ms |
| CPU 4.17x (mid), Slow 4G for code | resample-simd.wasm | 99 KB | 1124 ms |
| CPU 4.17x (mid), Slow 4G for code | stretchpitch-simd.wasm | 23 KB | 693 ms |

## Device test at phone speed

| Profile | Took (test only) | With page load | Long tasks | Picked |
|---|---|---|---|---|
| whole browser capped at 24% of one core, Slow 4G for code | 40.717 s | 43.8 s | 17, 1268 ms, 139 ms | mkv-h264-dts.mkv: remux, mkv-hevc10-hdr10-ac3.mkv: server, mkv-av1-opus.mkv: native, mp4-h264-aac.mp4: native |
| CPU 15.72x (low), Slow 4G for code | 40.034 s | 43.1 s | 28, 3639 ms, 290 ms | mkv-h264-dts.mkv: remux, mkv-hevc10-hdr10-ac3.mkv: server, mkv-av1-opus.mkv: native, mp4-h264-aac.mp4: native |
| CPU 4.17x (mid), Slow 4G for everything | 143.295 s | 146.1 s | 1, 77 ms, 77 ms | mkv-h264-dts.mkv: remux, mkv-hevc10-hdr10-ac3.mkv: server, mkv-av1-opus.mkv: native, mp4-h264-aac.mp4: native |
| CPU 4.17x (mid), Slow 4G for code | 35.391 s | 38.3 s | 1, 64 ms, 64 ms | mkv-h264-dts.mkv: remux, mkv-hevc10-hdr10-ac3.mkv: server, mkv-av1-opus.mkv: native, mp4-h264-aac.mp4: native |
