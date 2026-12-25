//! Integration boundary for remote-control libraries.
//!
//! Device identity is owned by aidesk-device. Networking RcService interfaces
//! will be implemented in subsequent steps.

// Check the upstream library dependencies without exposing their APIs yet.
use rc_ident as _;
use rc_net as _;
use rc_node as _;
use rc_proto as _;
