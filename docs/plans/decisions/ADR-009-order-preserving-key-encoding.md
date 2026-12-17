# ADR-009: Order-Preserving Key Encoding for MVCC Version Keys

## Status

**Provisional** (evidence-driven; produced by the Phase 0.2 storage/index validation pass).

## Decision metadata

| Field | Value |
|-------|-------|
| ADR | ADR-009 |
| Title | Fixed-width inverted big-endian `commit_ts` in the version-chain key (LEB128 is not order-preserving) |
| Status | Provisional |
| Date | 2026-12-17 (placeholder format retained) |
| Deciders | Phase 0 architecture team — Principal Database Architect; Storage Engine Engineer; Rust Systems Programmer; Database Performance Researcher |
| Related | ADR-001 (storage engine), ADR-003 (record format), ADR-004 (indexing), ADR-005 (transactions) |
| Supersedes | Corrects the key scheme written in `storage-engine.md` §5.2–§5.3 |

## Context / Problem

MVCC stores **all versions of one record under a shared `(table_id, record_id)` key
prefix** (`storage-engine.md` §5.3; ADR-005). The physical KV substrate (redb, ADR-001) is a
B-tree ordered by **raw key bytes compared lexicographically**, so "newest version first" is
*not* a separate index or a sort step — it must be **encoded into the key bytes themselves**.

The original spec (`storage-engine.md` §5.2–§5.3) wrote the version key as:

```
'R' + varint(table_id) + 16B record_id + desc(varint(commit_ts))
```

and claimed `desc(commit_ts)` — "the bitwise-inverted `CommitTs` varint" — makes the newest
version sort first. **This is incorrect**, and it is incorrect in a way that fails *silently*
(a wrong version is returned), so it cannot be left to Phase 1 as a comment.

### Why LEB128 is not order-preserving

A byte encoding `E` is *order-preserving* iff, for all values `a` and `b`:

```
a < b   ⟺   E(a) <lex E(b)        (byte-wise lexicographic comparison)
```

LEB128 (the unsigned varint used for the on-record header fields, ADR-003) emits the **low 7
bits first** and signals continuation with the high bit. Because the first byte is the low
bits — and because a larger value can carry *more* bytes — the first byte is **not monotone**
in the value. The minimal counterexample, on the boundary the spec's own key layout hits:

```
16383  =>  FF 7F           (2 bytes)
16384  =>  80 80 01        (3 bytes)

numeric:      16383 < 16384
byte-lex:     FF 7F  >  80 80 01      because 0xFF > 0x80 at byte 0
```

So `varint(16383)` sorts **after** `varint(16384)`. The order induced by LEB128 is broken on
every carry boundary, i.e. exactly around powers of two, which commit timestamps cross
constantly.

### Why inverting a varint does not fix it

`desc(varint(x))` was specified as the **bitwise inversion** of the varint bytes. Inverting all
bits of two byte strings of **equal length** flips their lexicographic comparison — so
inversion produces a correct *descending* order **only relative to an order that was already
correct**. LEB128's induced order is *not* numeric order, so inverting it yields a broken
descending order, not a numeric-descending one:

```
inv(varint(16383)) = 00 80
inv(varint(16384)) = 7F 7F FE

byte-lex:     00 80  <  7F 7F FE      → 16383 sorts BEFORE 16384
```

which is *ascending* on this pair (and the same broken windows persist elsewhere). There is no
bit inversion, XOR mask, or byte reversal that turns a **non**-order-preserving, **variable-
length** code into a total order over the u64 domain.

## Decision

Encode the MVCC `commit_ts` component of the version key as a **fixed-width 8-byte big-endian
`u64`, bitwise-inverted** for descending order:

```
version-key component  =  !(commit_ts as u64).to_be_bytes()      // 8 bytes, fixed width
```

i.e. `commit_ts` is serialized big-endian (most-significant byte first, which *is*
order-preserving for a fixed width) and then every one of the 8 bytes is inverted, which turns
ascending byte order into exact **descending** byte order over the **full u64 domain**.

The full version key becomes:

```
'R' + varint(table_id) + 16B record_id + BE64-inverted(commit_ts)
```

scope: **the key component only.** The `commit_timestamp` **inside the record body**
(ADR-003 §3) stays a **LEB128 varint**; no ordering is required there and compactness wins.
The same logical value therefore has two encodings, chosen per contract: *compact* on the
record, *order-preserving* in the key. LEB128 remains correct and unchanged everywhere else it
appears (IDs, versions, lengths, flags).

Encoding lives in `redunt-storage::keyspace::record_version_key` (which inverts the 8
big-endian bytes inline); a matching `decode_version_ts` helper — used by the tests — inverts
them back, so the two directions cannot drift.

## Candidate Approaches Considered

| Candidate | Description |
|-----------|-------------|
| (a) `varint(commit_ts)` | Original on-record style; smallest. |
| (b) `inv(varint(commit_ts))` | The original spec's `desc(...)`. |
| (c) **Fixed-width big-endian u64, bit-inverted** | **Recommended.** 8 bytes; exact descending order. |
| (d) Order-preserving *variable-length* integer (e.g. SQLite4-style most-significant-first varint with embedded length) | Compact and order-preserving. |
| (e) Separate "latest pointer" key per record | Avoids encoding the order into the key at all. |

## Advantages / Disadvantages of Each Candidate

| Candidate | Advantages | Disadvantages |
|-----------|------------|---------------|
| (a) `varint(commit_ts)` | Smallest (1–10 bytes) | **Not order-preserving** → wrong version returned; silent corruption |
| (b) `inv(varint)` | Same size as (a) | Still **not** order-preserving (inversion of a broken order is still broken); only *looks* like `desc` |
| **(c) fixed BE u64, inverted** | Exact total descending order over all u64; fixed length ⇒ trivial `[len-8..]` slice on decode; no boundary special cases; composes with the prefix scan | 8 bytes vs 1–10; +7 bytes on the key in the worst case (varint 1 byte) |
| (d) order-preserving varint | Compact **and** order-preserving | More complex (length bits in the first byte, edge cases); a hand-rolled codec to validate; no meaningful saving versus (c) once the 16-byte `record_id` dominates the key |
| (e) separate latest pointer | No key encoding needed | Extra write per commit and a second lookup on read; rejected in `storage-engine.md` §5.3 for Phase 1 |

## Performance and Operational Implications

- **Key size.** The version key is `1 + varint(table_id) + 16 (record_id) + 8`. The fixed 8
  bytes replace a 1–10-byte varint; the worst case is +7 bytes, and the `record_id` (16 B)
  already dominates the key. Cost is bounded and predictable.
- **Read path.** "Newest first" is free: the substrate's prefix scan returns entries already in
  the desired order, so a latest read is the **first** entry and a snapshot read at `S` is the
  **first** entry with `commit_ts <= S` (`storage-engine.md` §5.3). No in-memory re-sort.
- **Failure mode avoided.** Without (c) the engine can return an **older** version as "latest"
  around carry boundaries (e.g. between commits at ts 16383 and 16384) — a silent correctness
  bug, not a crash. This is the deciding operational argument: a few extra key bytes are
  cheaper than a class of version-visibility corruption that is hard to reproduce.
- **Reclamation is unaffected.** GC operates on the `(table_id, record_id)` prefix range
  (`storage-engine.md` §6); the fixed-width component does not change range-delete logic.

## Recommendation and Rationale

Adopt **(c)**: fixed-width big-endian `u64`, bit-inverted, for the `commit_ts` component of the
version-chain key, implemented by one shared encode/decode pair in `redunt-storage::keyspace`.
Rationale: the ordering is a **hard correctness requirement** on a byte-ordered substrate, and
(c) is the simplest encoding that satisfies it exactly, with a fixed length that makes decoding
a constant-time slice and removes all varint-boundary edge cases. (d) is the only plausible
compact alternative but buys little once the 16-byte `record_id` is adjacent, and adds a
custom codec to test. Compactness loses to correctness here; the 8 bytes are a deliberate,
measured-and-bounded cost.

## Confidence Level

**High** that LEB128 — and therefore `desc(varint(commit_ts))` — does **not** provide the
required ordering: this is a direct property of the encoding (counterexamples above), confirmed
by a property test over the full `u64` domain. **High** that fixed-width inverted big-endian is
exactly correct (it is a byte permutation of a fixed-width big-endian order). **Medium** only on
whether a future format could shrink the key with an order-preserving varint (d); no Phase 1
requirement needs it.

## Evidence and References

- Counterexamples by construction: `16383 → FF 7F` vs `16384 → 80 80 01` (LEB128 not monotone);
  `inv(...)` reverses a *non-numeric* order.
- Property test `version_keys_order_is_inverse_of_commit_ts`
  (`crates/redunt-storage/src/keyspace.rs`): for arbitrary `u64` `a`, `b`, asserts
  `a.cmp(&b) == key(b).cmp(&key(a))` — i.e. the key order is the exact inverse of `commit_ts`.
- Boundary test `version_key_commit_ts_boundaries_are_exact` (same file): keys for
  `{0, 1, 0xFF, 0x100, 0xFFFF, 0x1_0000, i64::MAX, u64::MAX-1, u64::MAX}` all have equal
  length and round-trip; `u64::MAX` sorts before `0`.
- Both tests were added and pass in the Phase 0.2 index-validation pass (see
  `docs/plans/benchmarks/results.md` §5).
- `storage-engine.md` §5.2–§5.3 — the corrected key layout.

## Finality and Revisit Triggers

**Provisional.** Revisit if any of:

- Experiment 3 (WAL/transactions) shows the 8-byte component is a material write-amplification
  cost at target scale and an order-preserving varint (d) is worth its complexity.
- The key layout is redesigned for a substrate whose comparator is *not* byte-lexicographic
  (e.g. a typed-key substrate), which would remove the need for byte-level encoding tricks.
- A second ordered component is added to the version key, requiring a shared composite
  order-preserving codec (would generalize (c), not replace it).

## Consequences

**Positive:** MVCC "newest-first" is exact over the whole `u64` domain; latest/snapshot reads
stay a single prefix scan; the silent wrong-version bug around carry boundaries is eliminated;
encode/decode is a fixed-length, branch-free slice.

**Negative:** +1–7 bytes per version key versus a naive varint; a second encoding for the same
logical value (record-body varint vs key big-endian) must be kept consistent by the shared
helper. The record-body encoding (ADR-003) is unchanged.

## References

- `docs/plans/architecture/storage-engine.md` §5.2–§5.4 (key spaces, MVCC chains, SE-2) — the
  layout this ADR corrects.
- `docs/plans/decisions/ADR-003-record-format.md` §3 (LEB128/zigzag on the record body).
- `docs/plans/decisions/ADR-004-indexing.md` §3 (the analogous canonical, order-preserving
  `IndexKey` contract — same principle, separate structure).
- `docs/plans/decisions/ADR-005-transaction-model.md` (CommitTs and version visibility).
- Google Protobuf — *Encoding* (varint reference). https://protobuf.dev/programming-guides/encoding/
- SQLite4 — *varint* format (an order-preserving variable-length integer, candidate (d)).
  https://sqlite.org/src4/doc/trunk/www/varint.wiki
