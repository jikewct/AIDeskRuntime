//! Integration boundary for remote-control libraries.
//!
//! This initial crate verifies library dependencies. RcService and the public
//! AIDesk-facing interfaces will be implemented in subsequent steps.

// Check the upstream library dependencies without exposing their APIs yet.
use rc_ident as _;
use rc_net as _;
use rc_node as _;
use rc_proto as _;
