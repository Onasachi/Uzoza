//! Admin service: incident pause and nothing else.
//!
//! The admin can stop new deposits and new payments. It cannot withdraw,
//! change a mandate or payee, block a withdrawal, or touch any balance.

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

/// Read-only snapshot of program-wide settings.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailConfig {
    pub admin: Option<ActorId>,
    pub paused: bool,
    pub vault_cap: u128,
    pub max_payees: u32,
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
            receipt_retention_blocks: RECEIPT_RETENTION_BLOCKS,
        }
    }

    /// What the program owes all vault owners. Equals the program balance.
    #[export]
    pub fn total_owed(&self) -> u128 {
        self.state.borrow().total_owed()
    }
}
