//! Vault service: owners open vaults, deposit VARA, withdraw it and close
//! the vault.
//!
//! `withdraw` and `close_vault` are the most important methods in the
//! program. They are never pausable, have no admin override, and only ever
//! pay the vault owner: the value travels in the reply to the owner's own
//! call.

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
    Closed {
        vault_id: VaultId,
        owner: ActorId,
        /// Value returned to the owner: the remaining balance plus any
        /// value attached to the close call.
        returned: u128,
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
    /// Opens a vault owned by the caller, funded with the attached VARA.
    /// A first deposit is required. Pausable.
    #[export(unwrap_result)]
    pub fn create_vault(&mut self) -> Result<VaultId, RailError> {
        let owner = Syscall::message_source();
        let amount = Syscall::message_value();
        let vault_id = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            if amount > s.vault_cap {
                return Err(RailError::VaultCapExceeded);
            }
            if s.vault_count_of(owner) >= MAX_VAULTS_PER_OWNER {
                return Err(RailError::TooManyVaults);
            }
            let id = s.next_vault_id;
            s.next_vault_id += 1;
            s.vaults.insert(
                id,
                VaultInfo {
                    owner,
                    balance: amount,
                    reserved: 0,
                    in_flight: 0,
                },
            );
            s.vaults_by_owner.entry(owner).or_default().insert(id);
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

    /// Adds the attached VARA to the vault. Owner only. Pausable.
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
                .and_then(|t| t.checked_add(vault.in_flight))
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
        ensure_no_value()?;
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

    /// Closes the vault, revokes every mandate on it and returns the whole
    /// remaining balance to the owner in the reply.
    ///
    /// Owner only, never pausable. The vault must have no open tabs and no
    /// payment in flight. A balance below the existential deposit cannot be
    /// sent on its own: attach value to top it up and it all comes back in
    /// the same reply.
    #[export(unwrap_result)]
    pub fn close_vault(&mut self, vault_id: VaultId) -> Result<CommandReply<u128>, RailError> {
        let caller = Syscall::message_source();
        let attached = Syscall::message_value();
        let returned = {
            let mut s = self.state.borrow_mut();
            let open_tabs = s.open_tab_count(vault_id);
            let vault = s.owned_vault_mut(vault_id, caller)?;
            if vault.reserved != 0 || vault.in_flight != 0 || open_tabs != 0 {
                return Err(RailError::VaultNotEmpty);
            }
            let returned = vault
                .balance
                .checked_add(attached)
                .ok_or(RailError::Overflow)?;
            ensure_transferable(returned)?;
            s.remove_vault(vault_id);
            returned
        };
        self.emit_event(VaultEvents::Closed {
            vault_id,
            owner: caller,
            returned,
        })
        .expect("emit");
        Ok(CommandReply::new(returned).with_value(returned))
    }

    /// One vault, if it exists.
    #[export]
    pub fn vault(&self, vault_id: VaultId) -> Option<VaultInfo> {
        self.state.borrow().vaults.get(&vault_id).cloned()
    }

    /// All vaults owned by `owner`.
    #[export]
    pub fn vaults_of(&self, owner: ActorId) -> Vec<(VaultId, VaultInfo)> {
        let s = self.state.borrow();
        s.vaults_by_owner
            .get(&owner)
            .into_iter()
            .flatten()
            .filter_map(|id| s.vaults.get(id).map(|v| (*id, v.clone())))
            .collect()
    }
}
