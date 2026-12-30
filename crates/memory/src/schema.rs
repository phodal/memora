//! Owned schema fragments for the memory bounded contexts.
//!
//! The database still receives one migration batch so existing installations
//! remain compatible, while each group has an explicit owner.

pub(crate) const ALL: &str = concat!(
    include_str!("schema_core.sql"),
    "\n",
    include_str!("schema_lifecycle.sql"),
    "\n",
    include_str!("schema_sharing.sql"),
    "\n",
    include_str!("schema_delivery.sql"),
);
