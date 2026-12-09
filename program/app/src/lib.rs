#![no_std]

//! UZOZA rail program: self-custodial per-call payments between AI agents.
//!
//! Services:
//! - `Vault`: owners deposit and withdraw VARA or a registered token
//!   (WUSDT, WUSDC); each vault holds one asset.
//! - `Mandate`: owners authorise agent keys within caps.
//! - `Pay`: agent keys pay whitelisted payees; anyone can `pay_direct`.
//! - `Tab`: metered tabs a provider draws from call by call.
//! - `Admin`: incident pause, raise-only caps, add-only token registry; no
//!   path to funds.

use sails_rs::{cell::RefCell, prelude::*};

pub mod admin;
pub mod mandate;
pub mod pay;
pub mod state;
pub mod tab;
pub mod token;
pub mod vault;

use state::{MAX_TOKENS, RailState, TokenInfo, is_valid_counterparty};

pub struct Program {
    state: RefCell<RailState>,
}

#[program]
impl Program {
    /// Deploys the rail. The deployer becomes admin (pause, raise caps, add
    /// tokens). `vault_cap` is the beta per-vault cap for VARA vaults;
    /// `tokens` are the accepted tokens with their per-vault caps. Caps can
    /// only be raised and tokens only added, never removed.
    pub fn new(vault_cap: u128, tokens: Vec<TokenInfo>) -> Self {
        assert!(tokens.len() <= MAX_TOKENS, "too many tokens");
        for (i, t) in tokens.iter().enumerate() {
            assert!(is_valid_counterparty(t.token), "invalid token address");
            assert!(
                tokens[..i].iter().all(|o| o.token != t.token),
                "duplicate token"
            );
        }
        Self {
            state: RefCell::new(RailState::new(Syscall::message_source(), vault_cap, tokens)),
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
