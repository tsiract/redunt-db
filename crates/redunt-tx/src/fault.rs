//! Re-export of the shared crash-injection points (`redunt-core::fault`);
//! `PLAN.md` §11 Exp.3; `recovery.md` §12.
//!
//! The points are defined once in `redunt-core` so the commit path
//! (`redunt-tx`), the projection-maintenance path (`redunt-server`) and the
//! operational backup path (`redunt-ops`) all name the same set. This module
//! re-exports them under the historical `redunt_tx::FaultPoint` /
//! `redunt_tx::fault::fire` paths. The aborting behaviour is compiled only under
//! the `fault-inject` feature (enabled by `--all-features` in `make check`); when
//! disabled [`fire`] is an inlined no-op.

pub use redunt_core::fault::{fire, FaultPoint};
