# Kievit Nest Camera (Pure FOL + Direct `libzmq` & `libm`)

Real-world FOL example binding directly to system **ZeroMQ** (`graph.pkg_config("libzmq")`) and **libm** (`graph.pkg_config("m")`) as **two independent `add_c_import` attachments** on one executable — with **zero `native/` C/C++ wrapper files** and **zero setup scripts**.

All calibration validation, Brown-Conrady pinhole undistortion/reprojection, 3D geometry, ray-ground intersection, protocol validation, message state tracking, fault deduplication, monotonic timing (`std::time::monotonic_ns`), POSIX signal trapping (`std::os::trap_signal` / `std::os::pending_signal`), exclusive template creation (`std::fs::create_new`), strict float/`u64` parsing (`std::strn::parse_flt` / `std::strn::parse_u64`), and CLI handling are implemented in pure FOL.

## Layout

- `build.fol` — declares `graph.pkg_config("m")` and `graph.pkg_config("libzmq")` with linear `void *` handles (`ZmqCtx`, `ZmqSocket`) and `void *` byte buffers (`zmq_send`, `zmq_recv`, `zmq_setsockopt`, `zmq_getsockopt`)
- `src/math3d/lib.fol` — 3D vector and 3x3 rotation matrix math
- `src/projector/lib.fol` — calibration JSON validation, pose/extrinsics, Brown-Conrady undistortion + reprojection check (`m::hypot`), ray-to-ground intersection
- `src/protocol/lib.fol` — `status_data` / `detection_data` schema validation, anchor projection, JSON output formatting, calibration template writer
- `src/state/lib.fol` — deterministic `ReceiverState` (2s communication timeout, status-100 health gate, monotonic capture ordering)
- `src/main.fol` — CLI parser, direct ZeroMQ `SUB` recv/drain loop, and live `inproc://` PUB→SUB `--self-test`

## Build & Run

```bash
folc code build
./.fol/install/bin/kievit_nest_camera --self-test
```

Generate a calibration template (fails if the file already exists):

```bash
./.fol/install/bin/kievit_nest_camera --write-template calibration.json
```

Subscribe to the Kievit detector:

```bash
./.fol/install/bin/kievit_nest_camera \
  --calibration calibration.json \
  --endpoint tcp://127.0.0.1:5555 \
  --anchor center \
  --max-age-s 2.0
```
