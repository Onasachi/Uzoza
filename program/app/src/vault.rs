//! Vault service: owners open vaults, deposit, withdraw and close them.
//!
//! A vault holds one asset, chosen at creation: VARA, or a token from the
//! rail's registry (WUSDT, WUSDC).
//!
//! `withdraw` and `close_vault` (and their token versions) are the most
//! important methods in the program. They are never pausable, have no admin
//! override, and only ever pay the vault owner. VARA travels in the reply to
//! the owner's own call; tokens are sent to the owner by the token program.
//!
//! Token methods wait for the token's reply. Every check happens before the
//! wait, so errors are only returned while nothing has changed. The books
//! are settled in the reply hook (`send_settled`), on gas reserved when the
//! message was sent, so they come out right even if the caller runs out of
//! gas after sending. The call then reports what happened (`TokenMove`).

use crate::{state::*, token};
use sails_rs::{cell::RefCell, prelude::*};

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum VaultEvents {
    Created {
        vault_id: VaultId,
        owner: ActorId,
        asset: Asset,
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
        /// Amount returned to the owner: the remaining balance, plus any
        /// VARA attached to the close call.
        returned: u128,
    },
    /// A token deposit or withdrawal did not go through; nothing moved and
    /// the vault is as it was.
    TokenTransferFailed {
        vault_id: VaultId,
        amount: u128,
        deposit: bool,
    },
}

/// What a token deposit or withdrawal did.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenMove {
    /// The tokens moved. `balance` is the vault's free balance after.
    Done { balance: u128 },
    /// The token refused (no allowance or balance, or the token is paused).
    /// Nothing moved; `balance` is unchanged.
    Failed { balance: u128 },
    /// The token has not answered yet. The rail settles the move the moment
    /// it does; check the vault later.
    Pending,
}

/// What `close_token_vault` did.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenClose {
    /// The balance was sent to the owner and the vault is closed.
    Closed { returned: u128 },
    /// The balance was sent, but a deposit arrived meanwhile, so the vault
    /// stays open. Close it again.
    Emptied { returned: u128 },
    /// The token refused; the vault is unchanged.
    Failed { balance: u128 },
    /// The token has not answered yet; the rail settles it when it does.
    Pending,
}

pub struct VaultService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> VaultService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

/// Checks a deposit of `amount` against the vault's cap, counting what it
/// holds, has reserved, has in flight and has pending.
fn ensure_within_cap(s: &RailState, vault: &VaultInfo, amount: u128) -> RailResult<()> {
    let cap = s.cap_of(vault.asset)?;
    let total = vault
        .balance
        .checked_add(vault.reserved)
        .and_then(|t| t.checked_add(vault.in_flight))
        .and_then(|t| t.checked_add(vault.pending_in))
        .and_then(|t| t.checked_add(amount))
        .ok_or(RailError::Overflow)?;
    if total > cap {
        Err(RailError::VaultCapExceeded)
    } else {
        Ok(())
    }
}

/// Opens an empty vault for `asset`. Callers check the asset first.
fn open_vault(s: &mut RailState, owner: ActorId, asset: Asset, balance: u128) -> RailResult<VaultId> {
    if s.vault_count_of(owner) >= MAX_VAULTS_PER_OWNER {
        return Err(RailError::TooManyVaults);
    }
    let id = s.next_vault_id;
    s.next_vault_id += 1;
    s.vaults.insert(
        id,
        VaultInfo {
            owner,
            asset,
            balance,
            reserved: 0,
            in_flight: 0,
            pending_in: 0,
        },
    );
    s.vaults_by_owner.entry(owner).or_default().insert(id);
    Ok(id)
}

#[service(events = VaultEvents)]
impl VaultService<'_> {
    /// Opens a VARA vault owned by the caller, funded with the attached VARA.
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
            open_vault(&mut s, owner, Asset::Vara, amount)?
        };
        self.emit_event(VaultEvents::Created {
            vault_id,
            owner,
            asset: Asset::Vara,
            amount,
        })
        .expect("emit");
        Ok(vault_id)
    }

    /// Opens an empty vault for a registered `token`, owned by the caller.
    /// Fund it with `deposit_token`. Pausable.
    #[export(unwrap_result)]
    pub fn create_token_vault(&mut self, token: ActorId) -> Result<VaultId, RailError> {
        let owner = Syscall::message_source();
        ensure_no_value()?;
        let asset = Asset::Token(token);
        let vault_id = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            s.cap_of(asset)?;
            open_vault(&mut s, owner, asset, 0)?
        };
        self.emit_event(VaultEvents::Created {
            vault_id,
            owner,
            asset,
            amount: 0,
        })
        .expect("emit");
        Ok(vault_id)
    }

    /// Adds the attached VARA to a VARA vault. Owner only. Pausable.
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
            let vault = s.vault(vault_id)?;
            if vault.owner != caller {
                return Err(RailError::NotVaultOwner);
            }
            if vault.asset != Asset::Vara {
                return Err(RailError::WrongAsset);
            }
            ensure_within_cap(&s, vault, amount)?;
            let vault = s.vault_mut(vault_id)?;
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

    /// Pulls `amount` of the vault's token from the owner into the vault.
    /// The owner first approves the rail for at least `amount` with the
    /// token's `Vft/Approve`. Owner only. Pausable.
    ///
    /// If the token refuses (no allowance, too little balance, token
    /// paused), nothing moves and the result is `Failed`.
    #[export(unwrap_result)]
    pub async fn deposit_token(&mut self, vault_id: VaultId, amount: u128) -> Result<TokenMove, RailError> {
        let caller = Syscall::message_source();
        ensure_no_value()?;
        let token = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            let vault = s.vault(vault_id)?;
            if vault.owner != caller {
                return Err(RailError::NotVaultOwner);
            }
            let Asset::Token(token) = vault.asset else {
                return Err(RailError::WrongAsset);
            };
            ensure_within_cap(&s, vault, amount)?;
            s.vault_mut(vault_id)?.pending_in += amount;
            token
        };
        let state = for_hook(self.state);
        let payload = token::transfer_from(caller, Syscall::program_id(), amount);
        let outcome = send_settled(token, payload, None, 0, move |reply| {
            let moved = token::moved(token::TRANSFER_FROM, reply.as_ref());
            let mut s = state.borrow_mut();
            // A vault with a pending deposit cannot be closed, so it exists.
            let Some(vault) = s.vaults.get_mut(&vault_id) else {
                return TokenMove::Failed { balance: 0 };
            };
            vault.pending_in = vault.pending_in.saturating_sub(amount);
            // Credit only a confirmed deposit, so the rail never owes more
            // than it holds.
            if moved == token::Moved::Yes {
                vault.balance = vault.balance.saturating_add(amount);
                TokenMove::Done { balance: vault.balance }
            } else {
                TokenMove::Failed { balance: vault.balance }
            }
        })
        .await
        .unwrap_or(TokenMove::Pending);
        let event = match outcome {
            TokenMove::Done { balance } => Some(VaultEvents::Deposited { vault_id, amount, balance }),
            TokenMove::Failed { .. } => Some(VaultEvents::TokenTransferFailed { vault_id, amount, deposit: true }),
            TokenMove::Pending => None,
        };
        if let Some(event) = event {
            self.emit_event(event).expect("emit");
        }
        Ok(outcome)
    }

    /// Sends `amount` of a VARA vault's free balance to the owner.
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
            if vault.asset != Asset::Vara {
                return Err(RailError::WrongAsset);
            }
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

    /// Sends `amount` of a token vault's free balance to the owner.
    ///
    /// Owner only, never pausable by the rail. The token itself can refuse
    /// (for example if its own admin paused it); then nothing moves and the
    /// result is `Failed`.
    #[export(unwrap_result)]
    pub async fn withdraw_token(&mut self, vault_id: VaultId, amount: u128) -> Result<TokenMove, RailError> {
        let caller = Syscall::message_source();
        ensure_no_value()?;
        if amount == 0 {
            return Err(RailError::ZeroAmount);
        }
        let token = {
            let mut s = self.state.borrow_mut();
            let vault = s.owned_vault_mut(vault_id, caller)?;
            let Asset::Token(token) = vault.asset else {
                return Err(RailError::WrongAsset);
            };
            if amount > vault.balance {
                return Err(RailError::InsufficientBalance);
            }
            vault.balance -= amount;
            vault.in_flight += amount;
            token
        };
        let state = for_hook(self.state);
        let outcome = send_settled(token, token::transfer(caller, amount), None, 0, move |reply| {
            settle_outgoing(state, vault_id, amount, token::moved(token::TRANSFER, reply.as_ref()))
        })
        .await
        .unwrap_or(TokenMove::Pending);
        let event = match outcome {
            TokenMove::Done { balance } => Some(VaultEvents::Withdrawn { vault_id, to: caller, amount, balance }),
            TokenMove::Failed { .. } => Some(VaultEvents::TokenTransferFailed { vault_id, amount, deposit: false }),
            TokenMove::Pending => None,
        };
        if let Some(event) = event {
            self.emit_event(event).expect("emit");
        }
        Ok(outcome)
    }

    /// Closes a VARA vault, revokes every mandate on it and returns the whole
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
            if vault.asset != Asset::Vara {
                return Err(RailError::WrongAsset);
            }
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

    /// Closes a token vault: sends its whole balance to the owner, revokes
    /// every mandate and removes the vault. Owner only, never pausable. The
    /// vault must have no open tabs and nothing in flight or pending.
    #[export(unwrap_result)]
    pub async fn close_token_vault(&mut self, vault_id: VaultId) -> Result<TokenClose, RailError> {
        let caller = Syscall::message_source();
        ensure_no_value()?;
        let (token, amount) = {
            let mut s = self.state.borrow_mut();
            let open_tabs = s.open_tab_count(vault_id);
            let vault = s.owned_vault_mut(vault_id, caller)?;
            let Asset::Token(token) = vault.asset else {
                return Err(RailError::WrongAsset);
            };
            if vault.reserved != 0 || vault.in_flight != 0 || vault.pending_in != 0 || open_tabs != 0 {
                return Err(RailError::VaultNotEmpty);
            }
            let amount = vault.balance;
            if amount == 0 {
                s.remove_vault(vault_id);
                drop(s);
                self.emit_event(VaultEvents::Closed { vault_id, owner: caller, returned: 0 })
                    .expect("emit");
                return Ok(TokenClose::Closed { returned: 0 });
            }
            vault.balance = 0;
            vault.in_flight = amount;
            (token, amount)
        };
        let state = for_hook(self.state);
        let outcome = send_settled(token, token::transfer(caller, amount), None, 0, move |reply| {
            let moved = token::moved(token::TRANSFER, reply.as_ref());
            let mut s = state.borrow_mut();
            let open_tabs = s.open_tab_count(vault_id);
            let Some(vault) = s.vaults.get_mut(&vault_id) else {
                return TokenClose::Failed { balance: 0 };
            };
            vault.in_flight = vault.in_flight.saturating_sub(amount);
            if moved == token::Moved::No {
                vault.balance = vault.balance.saturating_add(amount);
                return TokenClose::Failed { balance: vault.balance };
            }
            let empty = vault.balance == 0
                && vault.reserved == 0
                && vault.in_flight == 0
                && vault.pending_in == 0
                && open_tabs == 0;
            if empty {
                s.remove_vault(vault_id);
                TokenClose::Closed { returned: amount }
            } else {
                TokenClose::Emptied { returned: amount }
            }
        })
        .await
        .unwrap_or(TokenClose::Pending);
        let event = match outcome {
            TokenClose::Closed { returned } => Some(VaultEvents::Closed { vault_id, owner: caller, returned }),
            TokenClose::Emptied { returned } => {
                let balance = self.state.borrow().vaults.get(&vault_id).map_or(0, |v| v.balance);
                Some(VaultEvents::Withdrawn { vault_id, to: caller, amount: returned, balance })
            }
            TokenClose::Failed { .. } => Some(VaultEvents::TokenTransferFailed { vault_id, amount, deposit: false }),
            TokenClose::Pending => None,
        };
        if let Some(event) = event {
            self.emit_event(event).expect("emit");
        }
        Ok(outcome)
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

/// Settles a token withdrawal once the token has answered. Runs in the
/// reply hook; must not panic. A refusal is credited back; a confirmed or
/// unclear transfer counts as sent, so the rail never owes more than it
/// holds.
fn settle_outgoing(state: &RefCell<RailState>, vault_id: VaultId, amount: u128, moved: token::Moved) -> TokenMove {
    let mut s = state.borrow_mut();
    // A vault with tokens in flight cannot be closed, so it exists.
    let Some(vault) = s.vaults.get_mut(&vault_id) else {
        return TokenMove::Failed { balance: 0 };
    };
    vault.in_flight = vault.in_flight.saturating_sub(amount);
    if moved == token::Moved::No {
        vault.balance = vault.balance.saturating_add(amount);
        TokenMove::Failed { balance: vault.balance }
    } else {
        TokenMove::Done { balance: vault.balance }
    }
}
