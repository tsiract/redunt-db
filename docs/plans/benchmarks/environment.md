# ReduntDB — Benchmark Environment Record

> Status: Phase 0 — **characterized host, first measured runs recorded.** This file records
> the real host used for the Experiment 1 (record storage) and Experiment 2 (indexing) runs.
> Every value below was captured with the command named in the "How to capture" column on
> **2026-12-16**; nothing here is estimated. See `methodology.md` for the no-fabrication policy.
>
> Fields that could not be captured are written `not measured`/`unknown` (never a guess).

## 1. How to use this record

A benchmark result is only comparable to another if both share an environment record. Before
any run:

1. Duplicate the "Run environment record" block below into a per-run note (or fill a copy),
   and set an `ENV-ID` and date.
2. Capture **every** field with the actual command output on the host that produced the run.
3. Freeze the record — if the host, kernel, toolchain, or dependencies change, create a new
   `ENV-ID` rather than editing the old one.

If a field cannot be captured, write `unknown` (not a guess) and record why.

## 2. Run environment record

**ENV-ID: `env-phase0-2026-12-16-a`** (frozen; used by `results.md` §3).

| Field | Value | How captured |
|-------|-------|--------------|
| ENV-ID | `env-phase0-2026-12-16-a` | assigned |
| Date recorded | 2026-12-16 | run date |
| Hostname / identifier | `all-in-one-16-vci-7nklq` | `hostname` |
| Cloud / bare-metal | Virtualized guest (QEMU/KVM, full virtualization) on a shared platform | `lscpu` (Hypervisor vendor: KVM) |

### 2.1 CPU

| Field | Value | How captured |
|-------|-------|--------------|
| CPU model | Intel(R) Xeon(R) Platinum 8457C | `lscpu` |
| Physical cores | 1 core/socket × 1 socket = 1 physical core | `lscpu` |
| Logical threads | 2 (`nproc` = 2) | `lscpu`, `nproc` |
| Base / boost frequency | 2.0 GHz stated (QEMU-reported); boost not observable in-guest | `lscpu` |
| L1d / L1i cache | 48 KiB / 32 KiB (1 instance each) | `lscpu` |
| L2 cache | 2 MiB (1 instance) | `lscpu` |
| L3 cache | 97.5 MiB (1 instance) | `lscpu` |
| Microarchitecture | Intel Family 6, Model 143, Stepping 8 | `lscpu` |
| SMT/hyperthreading | On — 2 threads/core | `lscpu` |

### 2.2 Memory

| Field | Value | How captured |
|-------|-------|--------------|
| Total RAM | 3.8 GiB (≈1.3 GiB free, ≈3.0 GiB available at capture) | `free -h` |
| Memory type / speed | unknown (guest; not exposed) | platform metadata |
| NUMA topology / node count | 1 node (`0-1`) | `lscpu` |
| Configured hugepages | 0 (HugePages_Total = 0) | `/proc/meminfo` |

### 2.3 Disk / storage

| Field | Value | How captured |
|-------|-------|--------------|
| Device model | `vda` virtio (plus `pmem0` 1.2 GiB persistent-memory device, unused here) | `lsblk` |
| Interface (NVMe/SATA/…) | virtio (TRAN column blank; emulated) | `lsblk` |
| Reported fsync latency | not measured | — |
| Random read/write IOPS | not measured | — |
| Filesystem | ext4 (`/dev/vda`, mounted at `/workspace`, `rw,relatime`) | `findmnt -T /workspace` |
| Capacity / free | 40 GiB total, **≈2.2 GiB free at capture (95% used)** | `df -h /workspace` |

### 2.4 OS / kernel

| Field | Value | How captured |
|-------|-------|--------------|
| OS / distribution | Ubuntu 24.04.5 LTS (Noble Numbat) | `cat /etc/os-release` |
| Kernel version | 5.15.120.byteatom-ck.16 | `uname -a` |
| Scheduler / tuning | `not measured`; no `cpufreq` governor exposed (`no cpufreq`) | `/sys/.../scaling_governor` |
| Container / VM / bare metal | VM (KVM guest) on a shared multi-tenant host | `lscpu` |

### 2.5 Rust toolchain

| Field | Value | How captured |
|-------|-------|--------------|
| `rustc` version | 1.92.0 (ded5c06cf 2025-12-08) | `rustc --version --verbose` |
| LLVM version | 21.1.3 | `rustc --version --verbose` |
| Edition | 2021 | `Cargo.toml` |
| Target triple | x86_64-unknown-linux-gnu | `rustc --version --verbose` |
| `cargo` version | 1.92.0 (344c4567c 2025-10-21) | `cargo --version` |

### 2.6 Relevant dependency versions

Resolved versions from `Cargo.lock` (committed):

| Field | Value | How captured |
|-------|-------|--------------|
| redb | 2.6.4 | `Cargo.lock` |
| Criterion | 0.5.1 | `Cargo.lock` |
| uuid | 1.29.3 | `Cargo.lock` |
| thiserror | 2.0.21 | `Cargo.lock` |
| proptest | 1.12.0 | `Cargo.lock` |
| tempfile | 3.27.0 | `Cargo.lock` |
| RocksDB / Fjall / sled | not present (comparators not yet added; see `results.md` §4) | `Cargo.lock` |
| Tokio | not present yet (async boundary is Phase 1) | `Cargo.lock` |

### 2.7 Build profile

Benchmarks were built and run with `cargo bench` (the `bench` profile).

| Field | Value | How captured |
|-------|-------|--------------|
| Profile | `bench` (inherits `release`) | `Cargo.toml` |
| `opt-level` | 3 (default for release/bench; not overridden) | `Cargo.toml` |
| LTO | `thin` | `Cargo.toml` |
| `codegen-units` | 1 | `Cargo.toml` |
| `target-cpu` | not set (default generic x86-64 baseline; `RUSTFLAGS` unset) | build flags |
| `panic` strategy | `unwind` | `Cargo.toml` |

### 2.8 Benchmark harness

| Field | Value | How captured |
|-------|-------|--------------|
| Harness name | Criterion | `cargo bench` output |
| Harness version | 0.5.1 | `Cargo.lock` |
| Warmup time | 3.0 s per benchmark | Criterion default |
| Measurement time / samples | 5 s / 100 samples for micro + index benches; `sample_size(10)` for the fsync-heavy `storage` group | bench source |
| Statistical output | mean estimate with a 95% confidence interval (Criterion default) | Criterion output |

> **Percentile note.** Criterion 0.5.1 reports a confidence interval around the **mean**, not
> p50/p95/p99. The `results.md` tables therefore record the measured interval and label it as
> such; the p50/p95/p99 columns of the *template* tables remain `not produced` and require a
> dedicated percentile-reporting pass (tracked in `results.md` §12 limitations).

## 3. State of the current host

- The host is **characterized** as of `env-phase0-2026-12-16-a` (see above).
- It is a **constrained, shared 2-vCPU / 3.8 GiB guest with ~2.2 GiB free disk**; heavy C++
  substrates (RocksDB) and 10M-row datasets are **not feasible** here and are documented as
  out-of-scope limitations rather than silently skipped (see `results.md` §4, §11).
- The first real measurements (Experiment 1 + Experiment 2) are recorded in `results.md` §3.

## 4. Minimizing noise (guidance)

Benchmark quality depends on the host being in a stable, known state:

- **Frequency scaling:** set the CPU governor to a fixed performance mode; do not let the
  clock drift mid-run. *(Not possible on this guest — no `cpufreq` exposed.)*
- **Turbo / boost:** record whether turbo is enabled or disabled; a throttled run is not
  comparable to a sustained-frequency run. *(Not observable in-guest.)*
- **Thermal state:** allow thermal equilibrium before measuring; sustained vs burst results
  differ.
- **Background load:** stop unrelated services, indexing, backups, and other load generators.
  *(Shared multi-tenant host: not controllable.)*
- **Pinning:** pin the benchmark to fixed cores (`taskset` / `core_affinity`) and keep
  producer/consumer threads off the measured cores. *(Not applied in the first run.)*
- **NUMA:** record placement and pin memory/interrupts deliberately on multi-socket hosts.
  *(Single NUMA node here.)*
- **Cache state:** state explicitly whether the run is warm-cache or cold-cache.
  *(All first-run benchmarks are warm-cache / single-process.)*

**Consequence:** because the guest is shared and un-pinnable, absolute numbers from
`env-phase0-2026-12-16-a` are indicative and best used for **relative** comparisons within the
same run. This is stated again per-result in `results.md`.

## References

- PLAN.md §12.1 (report fields), §12.3 (fair comparison), §16 (development standards).
- `docs/plans/benchmarks/methodology.md` (§6 Reproducibility, §7 Tooling).
- `docs/plans/architecture/reduntdb-overview.md` §6.
- `lscpu`, `numactl --hardware`, `/proc/cpuinfo`, `/proc/meminfo` (Linux tooling).
