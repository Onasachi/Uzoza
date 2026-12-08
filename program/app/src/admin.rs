//! Admin service: incident pause and nothing else.
//!
//! The admin can stop new deposits and new payments. It cannot withdraw,
//! change a mandate or payee, block a withdrawal, or touch any balance.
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
    Paused { by: ActorId },
    Unpaused { by: ActorId },
    Renounced { by: ActorId },
}

/// Read-only snapshot of program-wide settings and limits.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailConfig {
    pub admin: Option<ActorId>,
    pub paused: bool,
    pub vault_cap: u128,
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
            s.paused = false;
        }
        self.emit_event(AdminEvents::Renounced { by })
            .expect("emit");
        Ok(())
    }

    #[export]
    pub fn config(&self) -> RailConfig {
        let s = self.state.borrow();
        RailConfig {
            admin: s.admin,
            paused: s.paused,
            vault_cap: s.vault_cap,
            max_payees: MAX_PAYEES as u32,
            max_vaults_per_owner: MAX_VAULTS_PER_OWNER as u32,
            max_agents_per_vault: MAX_AGENTS_PER_VAULT as u32,
            max_receipts_per_vault: MAX_RECEIPTS_PER_VAULT as u32,
            max_open_tabs_per_vault: MAX_OPEN_TABS_PER_VAULT as u32,
            receipt_retention_blocks: RECEIPT_RETENTION_BLOCKS,
        }
    }

    /// What the program owes: all vault balances, reservations and provider
    /// credits. Equals the program balance.
    #[export]
    pub fn total_owed(&self) -> u128 {
        self.state.borrow().total_owed()
    }
}
