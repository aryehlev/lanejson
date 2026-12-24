//! What is done differently with AVX-512, as in Ice Lake, Zen 4 and later processors.

pub(crate) const WIDE: bool = true;

pub(crate) mod flow;
pub(crate) mod many;
pub(crate) mod same;
pub(crate) mod scan;
pub(crate) mod skip;
pub(crate) mod tiny;
pub(crate) mod walk;
