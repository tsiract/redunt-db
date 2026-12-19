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

## 2. Run environment record — `env-phase0-2026-12-16-a` (M1/M2 runs)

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

## 3. Run environment record — `env-phase0-2026-12-17-a` (Phase 0.2 runs)

**ENV-ID: `env-phase0-2026-12-17-a`** (frozen; used by `results.md` §4–§5). This is the run
that produced the percentile comparator pass (`storage_compare`), the deterministic percentile
pass (`record_codec`), and the index write-overhead benchmarks (`index_lookup`/`index_write`).

The sandbox was rescheduled onto a **different guest of the same host family** than
`env-phase0-2026-12-16-a`, so a new `ENV-ID` is assigned rather than editing the old one. Only
the fields that differ are listed; **every CPU/cache/OS/kernel/toolchain field not listed here
is identical to §2** (same reported model, caches, OS, kernel, `rustc`/`cargo`, and target).

| Field | Value | How captured |
|-------|-------|--------------|
| ENV-ID | `env-phase0-2026-12-17-a` | assigned |
| Date recorded | 2026-12-17 (local, Asia/Shanghai; 2026-12-16 UTC) | run date |
| Hostname / identifier | `all-in-one-16-vci-4tpx7` | `hostname` |
| Cloud / bare-metal | Virtualized guest (QEMU/KVM) on a shared platform | `lscpu` (Hypervisor vendor: KVM) |
| CPU model | Intel(R) Xeon(R) Platinum 8457C (BIOS `pc-q35-5.2`) | `lscpu` |
| Logical threads / cores / sockets | 2 (`nproc` = 2) / 1 core per socket / 1 socket; SMT on | `lscpu`, `nproc` |
| L1d/L1i/L2/L3 cache | 48 KiB / 32 KiB / 2 MiB / 97.5 MiB (1 instance each) | `lscpu` |
| NUMA | 1 node (`0,1`) | `lscpu` |
| Total RAM | 3.8 GiB (≈1.1 GiB free, ≈3.0 GiB available at capture) | `free -h` |
| Disk | `vda` virtio, ext4 at `/workspace`; 40 GiB total, **≈2.1 GiB free (95% used)** | `df -h /workspace`, `lsblk` |
| Kernel | 5.15.120.byteatom-ck.16 | `uname -a` |
| OS | Ubuntu 24.04.5 LTS (Noble Numbat) | `/etc/os-release` |

### 3.1 Dependencies added since §2 (comparators now present)

| Field | Value | How captured |
|-------|-------|--------------|
| Fjall | 2.11.2 | `Cargo.lock` |
| rusqlite | 0.32.1 | `Cargo.lock` |
| libsqlite3-sys | 0.30.1 (system `libsqlite3`) | `Cargo.lock` |
| redb | 2.6.4 (unchanged) | `Cargo.lock` |
| RocksDB / sled | still not present (RocksDB out of scope on this disk; see `results.md` §4) | `Cargo.lock` |

### 3.2 Benchmark configuration for the Phase 0.2 runs

| Field | Value |
|-------|-------|
| Comparator datasets | `S` tier = 10,000 records (locked for this pass); seed `0x1234` |
| `storage_compare` command | `REDUNT_BENCH_N=10000 REDUNT_BENCH_SCAN_REPS=5 cargo bench --bench storage_compare` |
| Durability (matched per-commit) | redb = `fsync` per commit; Fjall = `fdatasync` per commit (`SyncAll`); SQLite = `journal_mode=DELETE`, `synchronous=FULL`; memory = non-durable lower bound |
| Identical key/value bytes | `redunt` `record_version_key` + `Record::encode` v1 for every engine |
| `record_codec` | Criterion + a deterministic percentile pass (n = 200,000 latency samples) |
| `index_lookup` | Criterion; groups `index_lookup` (point/range reads) and `index_write` (put/delete + commit against `MemoryStore`) |
| Raw output | `docs/plans/benchmarks/raw/storage-compare-phase0-2026-12-17.txt` |

> **Percentile note (updated).** Criterion 0.5.1 still reports a confidence interval around the
> **mean**. The dedicated percentile pass embedded in `storage_compare` and `record_codec` now
> produces true **p50/p90/p95/p99/max** latency (nearest-rank over raw per-operation samples),
> so the p50/p95/p99 columns of `results.md` §4–§5 are measured, not `not produced`.

## 4. Run environment record — `env-phase0-2026-12-17-b` (M3 transaction/WAL run)

**ENV-ID: `env-phase0-2026-12-17-b`** (frozen; used by `results.md` §6). This is the run that
produced the single-node transaction-engine percentile pass (`transactions` bench:
`redunt-tx` WAL + MVCC + OCC).

The sandbox was rescheduled onto a **different guest of the same host family** than
`env-phase0-2026-12-17-a`, so a new `ENV-ID` is assigned rather than editing the old one. Only
the fields that differ are listed; **every CPU/cache/OS/kernel/toolchain field not listed here
is identical to §2/§3** (same reported model, caches, OS, kernel, `rustc`/`cargo`, and target).

| Field | Value | How captured |
|-------|-------|--------------|
| ENV-ID | `env-phase0-2026-12-17-b` | assigned |
| Date recorded | 2026-12-17 (local, Asia/Shanghai) | run date |
| Hostname / identifier | `all-in-one-16-vci-djj8j` | `hostname` |
| Cloud / bare-metal | Virtualized guest (QEMU/KVM) on a shared platform | `uname -a` |
| CPU model | Intel(R) Xeon(R) Platinum 8457C | bench `env_meta()` (`/proc/cpuinfo`) |
| Logical threads / cores | 2 (`nproc` = 2) / 1 core per socket | `nproc`, bench output |
| Total RAM | 3.8 GiB (≈973 MiB free, ≈3.0 GiB available at capture) | `free -h` |
| Disk | `vda` virtio, ext4 at `/workspace`; 40 GiB total, **≈1.8 GiB free (96% used)** | `df -h /workspace` |
| Kernel | 5.15.120.byteatom-ck.16 | `uname -a` |
| OS | Ubuntu 24.04.5 LTS (Noble Numbat) | `/etc/os-release` |

### 4.1 Benchmark configuration for the M3 run

| Field | Value |
|-------|-------|
| Bench | `crates/redunt-bench/benches/transactions.rs` (percentile pass, `harness = false`) |
| Command | `cargo bench -p redunt-bench --bench transactions` |
| Engine under test | `redunt-tx::TransactionManager` over `MemoryStore` (lower bound) and `RedbStore` (durable) |
| Durability ordering | append `Begin`/`Put`/`Delete` frames → append `Commit` marker → `fsync` WAL → apply to engine → publish `visible_ts` → ack |
| Percentiles | nearest-rank over raw per-operation samples (`redunt_bench::stats`) |
| Raw output | `docs/plans/benchmarks/raw/transactions-m3-2026-12-17.txt` |
| Recovery harness | `crates/redunt-tx/tests/recovery.rs` — real child processes (`SIGABRT` via `REDUNT_FAULT_POINT`) |

## 5. Run environment record — `env-phase1-2026-12-17-a` (P1.3 benchmark validation)

**ENV-ID: `env-phase1-2026-12-17-a`** (frozen; used by `results.md` §3.3, §7–§11). This is the run
that produced the Phase 1 benchmark-validation pass: the projection, query-backed-field,
concurrency, partitioning, and record-format-reference percentile passes (five `harness = false`
benches in `redunt-bench`).

The sandbox is on the **same guest** as the M3 run (`env-phase0-2026-12-17-b`, §4) —
`all-in-one-16-vci-djj8j`. A new `ENV-ID` is assigned because the measured dependency set and
benchmark wires changed (the `redunt-projection`/`redunt-query`/`redunt-partition` crates are now
exercised). Every CPU/cache/OS/kernel/toolchain field not listed here is identical to §2/§4.

| Field | Value | How captured |
|-------|-------|--------------|
| ENV-ID | `env-phase1-2026-12-17-a` | assigned |
| Date recorded | 2026-12-17 (local, Asia/Shanghai) | run date |
| Hostname / identifier | `all-in-one-16-vci-djj8j` | `hostname` |
| Cloud / bare-metal | Virtualized guest (QEMU/KVM) on a shared platform | `uname -a`, bench `env_meta()` |
| CPU model | Intel(R) Xeon(R) Platinum 8457C (BIOS `pc-q35-5.2` @ 2.0 GHz) | `lscpu`, bench `env_meta()` |
| Logical threads / cores / sockets | 2 (`nproc` = 2) / 1 core per socket / 1 socket; SMT on (2 threads/core) | `lscpu`, `nproc` |
| Total RAM | 3.8 GiB (≈919 MiB free, ≈3.0 GiB available at capture) | `free -h` |
| Disk | `vda` virtio, ext4 at `/workspace`; 40 GiB total, **≈2.1 GiB free (95% used)** | `df -h /workspace` |
| Kernel | 5.15.120.byteatom-ck.16 (SMP, 2026-06-25) | `uname -a` |
| OS | Ubuntu 24.04.5 LTS (Noble Numbat) | `/etc/os-release` |
| Rust toolchain | `rustc` 1.92.0 (ded5c06cf 2025-12-08), `cargo` 1.92.0 (344c4567c 2025-10-21), edition 2021, `x86_64-unknown-linux-gnu` | `rustc --version --verbose`, `cargo --version` |

### 5.1 Dependencies added since §4

| Field | Value | How captured |
|-------|-------|--------------|
| `redunt-projection`, `redunt-query`, `redunt-partition` | workspace crates (version `0.0.0`), now wired into `redunt-bench` | `Cargo.lock` |
| `serde_json` | 1.0.157 (already present; now also used by the REC-6 JSON reference) | `Cargo.lock` |
| External comparator/engine deps | unchanged from §3.1 (`redb` 2.6.4, `fjall` 2.11.2, `rusqlite` 0.32.1) | `Cargo.lock` |

### 5.2 Benchmark configuration for the P1.3 runs

| Field | Value |
|-------|-------|
| Benches | `crates/redunt-bench/benches/{projections,query_mimic,scaling,partitioning,record_format}.rs` (`harness = false`, percentile pass) |
| Commands | `cargo bench -p redunt-bench --bench <name>` (one command per bench) |
| Tier gate | **reduced** tier by default (`REDUNT_BENCH_TIER=full` **or** `REDUNT_BENCH_FULL=1` selects the heavy tier). Only the reduced tier was run here; the heavy tier sizes are recorded in each harness via `redunt_bench::tiers::pick` and are **not** claimed as measured (see `results.md` §7–§11 N/A notes and §12.2) |
| Dataset generator | `redunt_bench::gen_records` (SplitMix64, fixed seed `0x5eed_0006`); sizes via `tiers::pick` |
| Engine under test | `MemoryStore` for the projection/query/scaling benches (isolates ReduntDB's own cost, **not** a durable engine); the partitioning simulator does no IO; record-format has no engine |
| Percentiles | nearest-rank over raw per-operation samples (`redunt_bench::stats`) |
| Raw output | `docs/plans/benchmarks/raw/{projections,query-mimic,scaling,partitioning,record-format}-p1.3-2026-12-17.txt` |
| Base commit | `aa01831` (P1.2) + the P1.3 working tree |

> **Reduced vs heavy tier.** The default (`reduced`) sizes are small so an ordinary `cargo bench`
> stays fast on this 2-vCPU guest; the `heavy` sizes (100k/1M-scale) are opt-in through the tier
> gate but were **not** run here — the host cannot hold the 1M/10M tiers (`results.md` §5, §12).
> Every result cell in `results.md` §7–§11 is therefore labeled `reduced`, and the 1M/10M template
> rows are marked **N/A (not run)** rather than estimated.

## 6. State of the current host

- The host is **characterized** as of `env-phase0-2026-12-17-a` (see §3); the earlier
  `env-phase0-2026-12-16-a` record (§2) remains frozen for the M1/M2 runs, and the M3 run is
  recorded under `env-phase0-2026-12-17-b` (§4).
- It is a **constrained, shared 2-vCPU / 3.8 GiB guest with ~2 GiB free disk**; heavy C++
  substrates (RocksDB) and 10M-row datasets are **not feasible** here and are documented as
  out-of-scope limitations rather than silently skipped (see `results.md` §4, §11).
- The measured runs are recorded in `results.md` §3 (M1/M2, `env-phase0-2026-12-16-a`),
  §4–§5 (Phase 0.2, `env-phase0-2026-12-17-a`), §6 (M3 transactions/WAL,
  `env-phase0-2026-12-17-b`), and §3.3 + §7–§11 (P1.3 benchmark validation,
  `env-phase1-2026-12-17-a`).

## 7. Minimizing noise (guidance)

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
