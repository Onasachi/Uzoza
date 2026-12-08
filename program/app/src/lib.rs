#![no_std]

//! UZOZA rail program: self-custodial per-call payments between AI agents.
//!
//! Services:
//! - `Vault`: owners deposit and withdraw.
//! - `Mandate`: owners authorise agent keys within caps.
//! - `Pay`: agent keys pay whitelisted payees; anyone can `pay_direct`.
//! - `Tab`: metered tabs a provider draws from call by call.
//! - `Admin`: incident pause only; no path to funds.

use sails_rs::{cell::RefCell, prelude::*};

pub mod admin;
pub mod mandate;
pub mod pay;
pub mod state;
pub mod tab;
pub mod vault;

use state::RailState;

pub struct Program {
    state: RefCell<RailState>,
}

#[program]
impl Program {
    /// Deploys the rail. The deployer becomes admin (pause, raise the cap).
    /// `vault_cap` is the beta per-vault deposit cap. The admin can raise it
    /// with `Admin/RaiseVaultCap`, never lower it.
    pub fn new(vault_cap: u128) -> Self {
        Self {
            state: RefCell::new(RailState::new(Syscall::message_source(), vault_cap)),
        }
    }

    pub fn vault(&self) -> vault::VaultService<'_> {
        vault::VaultService::new(&self.state)
    }

    pub fn mandate(&self) -> mandate::MandateService<'_> {
        mandate::MandateService::new(&self.state)
    }

    pub fn pay(&self) -> pay::PayService<'_> {
        pay::PayService::new(&self.state)
    }

    pub fn tab(&self) -> tab::TabService<'_> {
        tab::TabService::new(&self.state)
    }

    pub fn admin(&self) -> admin::AdminService<'_> {
        admin::AdminService::new(&self.state)
    }
}
