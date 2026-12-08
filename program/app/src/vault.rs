//! Vault service: owners open vaults, deposit VARA and withdraw it.
//!
//! `withdraw` is the most important method in the program. It is never
//! pausable, has no admin override, and always pays the vault owner.

use crate::state::*;
use sails_rs::{cell::RefCell, prelude::*};

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum VaultEvents {
    Created {
        vault_id: VaultId,
        owner: ActorId,
        amount: u128,
    },
    Deposited {
        vault_id: VaultId,
        amount: u128,
        balance: u128,
    },
    Withdrawn {
        vault_id: VaultId,
        to: ActorId,
        amount: u128,
        balance: u128,
    },
}

pub struct VaultService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> VaultService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

#[service(events = VaultEvents)]
impl VaultService<'_> {
    /// Opens a vault owned by the caller, funded with any attached VARA.
    #[export(unwrap_result)]
    pub fn create_vault(&mut self) -> Result<VaultId, RailError> {
        let owner = Syscall::message_source();
        let amount = Syscall::message_value();
        let vault_id = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount > s.vault_cap {
                return Err(RailError::VaultCapExceeded);
            }
            let id = s.next_vault_id;
            s.next_vault_id += 1;
            s.vaults.insert(
                id,
                VaultInfo {
                    owner,
                    balance: amount,
                    reserved: 0,
                },
            );
            id
        };
        self.emit_event(VaultEvents::Created {
            vault_id,
            owner,
            amount,
        })
        .expect("emit");
        Ok(vault_id)
    }

    /// Adds the attached VARA to the vault. Owner only.
    #[export(unwrap_result)]
    pub fn deposit(&mut self, vault_id: VaultId) -> Result<u128, RailError> {
        let caller = Syscall::message_source();
        let amount = Syscall::message_value();
        let balance = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            let cap = s.vault_cap;
            let vault = s.owned_vault_mut(vault_id, caller)?;
            let total = vault
                .balance
                .checked_add(vault.reserved)
                .and_then(|t| t.checked_add(amount))
                .ok_or(RailError::Overflow)?;
            if total > cap {
                return Err(RailError::VaultCapExceeded);
            }
            vault.balance += amount;
            vault.balance
        };
        self.emit_event(VaultEvents::Deposited {
            vault_id,
            amount,
            balance,
        })
        .expect("emit");
        Ok(balance)
    }

    /// Sends `amount` of the vault's free balance to the owner.
    ///
    /// Owner only. Works at all times, including while the program is paused.
    /// The value travels in the reply, so it can only ever reach the caller,
    /// who must be the owner.
    #[export(unwrap_result)]
    pub fn withdraw(
        &mut self,
        vault_id: VaultId,
        amount: u128,
    ) -> Result<CommandReply<u128>, RailError> {
        let caller = Syscall::message_source();
        if Syscall::message_value() != 0 {
            // Value attached to a withdraw would be stranded; refuse it.
            return Err(RailError::UnexpectedValue);
        }
        if amount == 0 {
            return Err(RailError::ZeroAmount);
        }
        ensure_transferable(amount)?;
        let balance = {
            let mut s = self.state.borrow_mut();
            let vault = s.owned_vault_mut(vault_id, caller)?;
            if amount > vault.balance {
                return Err(RailError::InsufficientBalance);
            }
            vault.balance -= amount;
            vault.balance
        };
        self.emit_event(VaultEvents::Withdrawn {
            vault_id,
            to: caller,
            amount,
            balance,
        })
        .expect("emit");
        Ok(CommandReply::new(balance).with_value(amount))
    }

    /// One vault, if it exists.
    #[export]
    pub fn vault(&self, vault_id: VaultId) -> Option<VaultInfo> {
        self.state.borrow().vaults.get(&vault_id).cloned()
    }

    /// All vaults owned by `owner`.
    #[export]
    pub fn vaults_of(&self, owner: ActorId) -> Vec<(VaultId, VaultInfo)> {
        self.state
            .borrow()
            .vaults
            .iter()
            .filter(|(_, v)| v.owner == owner)
            .map(|(id, v)| (*id, v.clone()))
            .collect()
    }
}
