//! Admin service: incident pause, raising the beta deposit caps, and adding
//! tokens.
//!
//! The admin can stop new deposits and new payments, raise the per-vault
//! deposit caps, and add tokens to the registry. It cannot lower a cap,
//! remove a token, withdraw, change a mandate or payee, block a withdrawal,
//! or touch any balance.
//!
//! The role is set to the deployer at deploy, can be handed over in two
//! steps (`propose_admin`, then `accept_admin` by the new admin, so it can
//! move to a multisig and never to a mistyped address), and can be
//! renounced for good. Whoever holds it gets the same limited power.
//! Renouncing also freezes the cap where it stands, so raise it first (to
//! `u128::MAX` to remove it) if the beta limit should not outlive the role.
//!
//! Pause scope. While paused, these are refused: `create_vault`, `deposit`,
//! `pay`, `pay_direct`, `open_tab` and `draw`. These always work:
//! `withdraw`, `close_vault`, `grant`, `revoke`, `close_tab`,
//! `claim_credits` and every query.

use crate::state::*;
use sails_rs::{cell::RefCell, prelude::*};

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum AdminEvents {
    Paused {
        by: ActorId,
    },
    Unpaused {
        by: ActorId,
    },
    Renounced {
        by: ActorId,
    },
    /// The admin proposed handing the role to `proposed`.
    AdminProposed {
        by: ActorId,
        proposed: ActorId,
    },
    /// `to` accepted the role from `from`.
    AdminTransferred {
        from: ActorId,
        to: ActorId,
    },
    /// The per-vault deposit cap went up from `from` to `to`.
    VaultCapRaised {
        by: ActorId,
        from: u128,
        to: u128,
    },
    /// A token was added to the registry.
    TokenAdded {
        by: ActorId,
        token: ActorId,
        vault_cap: u128,
    },
    /// A token's per-vault cap went up from `from` to `to`.
    TokenCapRaised {
        by: ActorId,
        token: ActorId,
        from: u128,
        to: u128,
    },
}

/// Read-only snapshot of program-wide settings and limits.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailConfig {
    pub admin: Option<ActorId>,
    /// Proposed new admin waiting to accept, if any.
    pub pending_admin: Option<ActorId>,
    pub paused: bool,
    /// Per-vault cap for VARA vaults.
    pub vault_cap: u128,
    /// Accepted tokens and their per-vault caps.
    pub tokens: Vec<TokenInfo>,
    pub max_payees: u32,
    pub max_vaults_per_owner: u32,
    pub max_agents_per_vault: u32,
    pub max_receipts_per_vault: u32,
    pub max_open_tabs_per_vault: u32,
    pub receipt_retention_blocks: u32,
}

pub struct AdminService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> AdminService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }

    fn ensure_admin(&self) -> RailResult<ActorId> {
        ensure_no_value()?;
        let caller = Syscall::message_source();
        match self.state.borrow().admin {
            Some(admin) if admin == caller => Ok(caller),
            _ => Err(RailError::NotAdmin),
        }
    }
}

#[service(events = AdminEvents)]
impl AdminService<'_> {
    /// Stops new deposits and payments. Withdrawals stay open.
    #[export(unwrap_result)]
    pub fn pause(&mut self) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        self.state.borrow_mut().paused = true;
        self.emit_event(AdminEvents::Paused { by }).expect("emit");
        Ok(())
    }

    #[export(unwrap_result)]
    pub fn unpause(&mut self) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        self.state.borrow_mut().paused = false;
        self.emit_event(AdminEvents::Unpaused { by }).expect("emit");
        Ok(())
    }

    /// Removes the admin role for good. The program is left unpaused so
    /// that renouncing can never freeze payments.
    #[export(unwrap_result)]
    pub fn renounce(&mut self) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        {
            let mut s = self.state.borrow_mut();
            s.admin = None;
            s.pending_admin = None;
            s.paused = false;
        }
        self.emit_event(AdminEvents::Renounced { by })
            .expect("emit");
        Ok(())
    }

    /// Proposes `proposed` as the next admin. Takes effect only when
    /// `proposed` calls `accept_admin`. A new proposal replaces the last.
    #[export(unwrap_result)]
    pub fn propose_admin(&mut self, proposed: ActorId) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        if !is_valid_counterparty(proposed) || proposed == by {
            return Err(RailError::InvalidAdmin);
        }
        self.state.borrow_mut().pending_admin = Some(proposed);
        self.emit_event(AdminEvents::AdminProposed { by, proposed })
            .expect("emit");
        Ok(())
    }

    /// Accepts the admin role. Only the proposed admin can call it.
    #[export(unwrap_result)]
    pub fn accept_admin(&mut self) -> Result<(), RailError> {
        ensure_no_value()?;
        let caller = Syscall::message_source();
        let from = {
            let mut s = self.state.borrow_mut();
            if s.pending_admin != Some(caller) {
                return Err(RailError::NotPendingAdmin);
            }
            let from = s.admin.ok_or(RailError::NotAdmin)?;
            s.admin = Some(caller);
            s.pending_admin = None;
            from
        };
        self.emit_event(AdminEvents::AdminTransferred { from, to: caller })
            .expect("emit");
        Ok(())
    }

    /// Raises the per-vault deposit cap to `new_cap`. The cap can only go
    /// up, so this never refuses a deposit that the old cap allowed and
    /// never touches a balance. `u128::MAX` removes the cap.
    #[export(unwrap_result)]
    pub fn raise_vault_cap(&mut self, new_cap: u128) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        let from = {
            let mut s = self.state.borrow_mut();
            if new_cap <= s.vault_cap {
                return Err(RailError::CapNotRaised);
            }
            let from = s.vault_cap;
            s.vault_cap = new_cap;
            from
        };
        self.emit_event(AdminEvents::VaultCapRaised {
            by,
            from,
            to: new_cap,
        })
        .expect("emit");
        Ok(())
    }

    /// Adds `token` to the registry with a per-vault cap. Tokens can never
    /// be removed, so no vault can be stranded.
    #[export(unwrap_result)]
    pub fn add_token(&mut self, token: ActorId, vault_cap: u128) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        {
            let mut s = self.state.borrow_mut();
            if !is_valid_counterparty(token) {
                return Err(RailError::TokenNotAllowed);
            }
            if s.tokens.contains_key(&token) {
                return Err(RailError::TokenAlreadyAdded);
            }
            if s.tokens.len() >= MAX_TOKENS {
                return Err(RailError::TooManyTokens);
            }
            s.tokens.insert(token, vault_cap);
        }
        self.emit_event(AdminEvents::TokenAdded { by, token, vault_cap })
            .expect("emit");
        Ok(())
    }

    /// Raises a token's per-vault cap. Like the VARA cap, it can only go up.
    #[export(unwrap_result)]
    pub fn raise_token_cap(&mut self, token: ActorId, new_cap: u128) -> Result<(), RailError> {
        let by = self.ensure_admin()?;
        let from = {
            let mut s = self.state.borrow_mut();
            let cap = s.tokens.get_mut(&token).ok_or(RailError::TokenNotAllowed)?;
            if new_cap <= *cap {
                return Err(RailError::CapNotRaised);
            }
            let from = *cap;
            *cap = new_cap;
            from
        };
        self.emit_event(AdminEvents::TokenCapRaised { by, token, from, to: new_cap })
            .expect("emit");
        Ok(())
    }

    #[export]
    pub fn config(&self) -> RailConfig {
        let s = self.state.borrow();
        RailConfig {
            admin: s.admin,
            pending_admin: s.pending_admin,
            paused: s.paused,
            vault_cap: s.vault_cap,
            tokens: s
                .tokens
                .iter()
                .map(|(t, c)| TokenInfo { token: *t, vault_cap: *c })
                .collect(),
            max_payees: MAX_PAYEES as u32,
            max_vaults_per_owner: MAX_VAULTS_PER_OWNER as u32,
            max_agents_per_vault: MAX_AGENTS_PER_VAULT as u32,
            max_receipts_per_vault: MAX_RECEIPTS_PER_VAULT as u32,
            max_open_tabs_per_vault: MAX_OPEN_TABS_PER_VAULT as u32,
            receipt_retention_blocks: RECEIPT_RETENTION_BLOCKS,
        }
    }

    /// What the program owes in `asset`: all vault balances, reservations
    /// and provider credits of that asset. At rest it equals the program's
    /// balance of that asset.
    #[export]
    pub fn total_owed(&self, asset: Asset) -> u128 {
        self.state.borrow().total_owed(asset)
    }
}
