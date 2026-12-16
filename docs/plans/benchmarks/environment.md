# ReduntDB — Benchmark Environment Record

> Status: Phase 0 — documentation. **No measurements exist yet.** This file defines the
> *environment record template* that must be filled in and frozen for every benchmark run,
> as required by PLAN.md §12.1 ("Report: … Hardware … Operating system … Rust version …
> Dependency versions").
>
> **The current measurement host is unverified and not yet characterized.** All hardware,
> OS, toolchain, and dependency fields below are marked **TO BE RECORDED**. No values have
> been measured, and none may be invented. See `methodology.md` for the no-fabrication policy.

## 1. How to use this record

A benchmark result is only comparable to another if both share an environment record. Before
any run:

1. Duplicate the "Run environment record" block below into a per-run note (or fill a copy),
   and set an `ENV-ID` and date.
2. Capture **every** field with the actual command output on the host that produced the run.
3. Freeze the record — if the host, kernel, toolchain, or dependencies change, create a new
   `ENV-ID` rather than editing the old one.

If a field cannot be captured, write `unknown` (not a guess) and record why.

## 2. Run environment record (template)

| Field | Value | How to capture |
|-------|-------|----------------|
| ENV-ID | TO BE RECORDED | assigned per frozen record |
| Date recorded | TO BE RECORDED | run date |
| Hostname / identifier | TO BE RECORDED | `hostname` |
| Cloud / bare-metal | TO BE RECORDED | provider + instance type |

### 2.1 CPU

| Field | Value | How to capture |
|-------|-------|----------------|
| CPU model | TO BE RECORDED | `lscpu`, `/proc/cpuinfo` |
| Physical cores | TO BE RECORDED | `lscpu` |
| Logical threads | TO BE RECORDED | `lscpu` |
| Base / boost frequency | TO BE RECORDED | `lscpu`, `/sys/devices/system/cpu/` |
| L1 / L2 / L3 cache size | TO BE RECORDED | `lscpu` |
| Microarchitecture | TO BE RECORDED | `lscpu` |
| SMT/hyperthreading | TO BE RECORDED | `lscpu` |

### 2.2 Memory

| Field | Value | How to capture |
|-------|-------|----------------|
| Total RAM | TO BE RECORDED | `free -h` |
| Memory type / speed | TO BE RECORDED | platform metadata (may be unknown) |
| NUMA topology / node count | TO BE RECORDED | `numactl --hardware` |
| Configured hugepages | TO BE RECORDED | `/proc/meminfo` |

### 2.3 Disk / storage

| Field | Value | How to capture |
|-------|-------|----------------|
| Device model | TO BE RECORDED | `lsblk -d -o NAME,MODEL` |
| Interface (NVMe/SATA/…) | TO BE RECORDED | `lsblk -d -o NAME,TRAN` |
| Reported fsync latency | TO BE RECORDED | measured with a real run |
| Random read/write IOPS | TO BE RECORDED | measured with a real run |
| Filesystem | TO BE RECORDED | `findmnt` |

### 2.4 OS / kernel

| Field | Value | How to capture |
|-------|-------|----------------|
| OS / distribution | TO BE RECORDED | `cat /etc/os-release` |
| Kernel version | TO BE RECORDED | `uname -r` |
| Scheduler / tuning | TO BE RECORDED | governor settings, `nice`/`chrt` |
| Container / VM / bare metal | TO BE RECORDED | runtime metadata |

### 2.5 Rust toolchain

| Field | Value | How to capture |
|-------|-------|----------------|
| `rustc` version | TO BE RECORDED | `rustc --version` |
| Edition | TO BE RECORDED | `Cargo.toml` |
| Target triple | TO BE RECORDED | host triple |
| `cargo` version | TO BE RECORDED | `cargo --version` |

### 2.6 Relevant dependency versions

| Field | Value | How to capture |
|-------|-------|----------------|
| redb | TO BE RECORDED | `Cargo.lock` |
| RocksDB (bindings + lib) | TO BE RECORDED | `Cargo.lock` |
| Fjall / sled | TO BE RECORDED | `Cargo.lock` |
| Tokio | TO BE RECORDED | `Cargo.lock` |
| Criterion | TO BE RECORDED | `Cargo.lock` |
| Other measured deps | TO BE RECORDED | `Cargo.lock` |

### 2.7 Build profile

| Field | Value | How to capture |
|-------|-------|----------------|
| Profile (debug/release) | TO BE RECORDED | `Cargo.toml` |
| `opt-level` | TO BE RECORDED | build flags |
| LTO | TO BE RECORDED | build flags |
| `codegen-units` | TO BE RECORDED | build flags |
| `target-cpu` | TO BE RECORDED | `RUSTFLAGS` |
| `panic` strategy | TO BE RECORDED | build flags |

### 2.8 Benchmark harness

| Field | Value | How to capture |
|-------|-------|----------------|
| Harness name | TO BE RECORDED | e.g. Criterion |
| Harness version | TO BE RECORDED | `Cargo.lock` |
| Warmup / measurement time | TO BE RECORDED | harness config |
| Sample size / repetitions | TO BE RECORDED | harness config |

## 3. State of the current host

- **No field above has been recorded yet.** The measurement host is unverified and not yet
  characterized; its CPU, memory, disk, OS, toolchain, and dependencies are all unknown.
- **No benchmark measurement of any kind exists.** There are no numbers to report, so none
  are reported. See `results.md`.

## 4. Minimizing noise (guidance)

Benchmark quality depends on the host being in a stable, known state:

- **Frequency scaling:** set the CPU governor to a fixed performance mode; do not let the
  clock drift mid-run.
- **Turbo / boost:** record whether turbo is enabled or disabled; a throttled run is not
  comparable to a sustained-frequency run.
- **Thermal state:** allow thermal equilibrium before measuring; sustained vs burst results
  differ.
- **Background load:** stop unrelated services, indexing, backups, and other load generators.
- **Pinning:** pin the benchmark to fixed cores (`taskset` / `core_affinity`) and keep
  producer/consumer threads off the measured cores.
- **NUMA:** record placement and pin memory/interrupts deliberately on multi-socket hosts.
- **Cache state:** state explicitly whether the run is warm-cache or cold-cache.

## References

- PLAN.md §12.1 (report fields), §12.3 (fair comparison), §16 (development standards).
- `docs/plans/benchmarks/methodology.md` (§6 Reproducibility, §7 Tooling).
- `docs/plans/architecture/reduntdb-overview.md` §6.
- `lscpu`, `numactl --hardware`, `/proc/cpuinfo`, `/proc/meminfo` (Linux tooling).
