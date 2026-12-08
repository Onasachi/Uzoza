//! Pay service: an agent key pays a whitelisted payee from a vault, and
//! anyone can forward attached VARA to a payee with `pay_direct`.
//!
//! Every payment goes straight to the payee in the same call. The program
//! never holds a pooled provider balance.

use crate::state::*;
use sails_rs::{cell::RefCell, prelude::*};

/// Most receipts one `recent_receipts` query returns.
pub const MAX_RECEIPTS_PER_QUERY: u32 = 100;

#[event]
#[sails_type]
#[derive(Clone, Debug, PartialEq)]
pub enum PayEvents {
    /// A payment was made. This event is the permanent receipt.
    Paid(Receipt),
}

pub struct PayService<'a> {
    state: &'a RefCell<RailState>,
}

impl<'a> PayService<'a> {
    pub fn new(state: &'a RefCell<RailState>) -> Self {
        Self { state }
    }
}

/// Runs every check of `pay` in the order the plan fixes, then debits the
/// vault and the mandate's budgets. Value is sent by the caller.
pub fn authorize_and_debit(
    s: &mut RailState,
    agent: ActorId,
    vault_id: VaultId,
    payee: ActorId,
    amount: u128,
    call_ref: H256,
    now: u32,
) -> RailResult<()> {
    // 1. Program is not paused.
    s.ensure_not_paused()?;
    if amount == 0 {
        return Err(RailError::ZeroAmount);
    }
    ensure_transferable(amount)?;
    s.vault(vault_id)?;
    // 2. Caller holds a live mandate on this vault.
    let mandate = s
        .mandates
        .get_mut(&(vault_id, agent))
        .ok_or(RailError::MandateNotFound)?;
    if mandate.is_expired(now) {
        return Err(RailError::MandateExpired);
    }
    // 3. Payee is on the whitelist.
    if mandate.payees.binary_search(&payee).is_err() {
        return Err(RailError::PayeeNotAllowed);
    }
    // 4 + 5. Per-payment cap, then the period and lifetime budgets.
    mandate.spend(amount, now)?;
    // 6. Vault balance covers the amount.
    let vault = s.vault_mut(vault_id)?;
    if amount > vault.balance {
        return Err(RailError::InsufficientBalance);
    }
    vault.balance -= amount;
    // 7. call_ref has not been used before on this vault.
    if s.vault_ref_used(vault_id, call_ref) {
        return Err(RailError::DuplicateCallRef);
    }
    Ok(())
}

/// Sends `amount` to `to` with zero gas. For a user account Vara delivers the
/// value at once and skips the mailbox.
fn send_value(to: ActorId, amount: u128) -> RailResult<()> {
    sails_rs::gstd::msg::send_bytes_with_gas(to, [], 0, amount)
        .map(|_| ())
        .map_err(|_| RailError::TransferFailed)
}

#[service(events = PayEvents)]
impl PayService<'_> {
    /// Pays `amount` from `vault_id` to `payee`, signed by an agent key
    /// holding a mandate on the vault. Returns the receipt.
    #[export(unwrap_result)]
    pub fn pay(
        &mut self,
        vault_id: VaultId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
    ) -> Result<Receipt, RailError> {
        let agent = Syscall::message_source();
        let now = Syscall::block_height();
        ensure_no_value()?;
        // 8. Debit state first, then send the value, then emit.
        let receipt = {
            let mut s = self.state.borrow_mut();
            authorize_and_debit(&mut s, agent, vault_id, payee, amount, call_ref, now)?;
            s.record_vault_receipt(
                ReceiptKind::Pay,
                vault_id,
                None,
                agent,
                payee,
                amount,
                call_ref,
                now,
            )
        };
        // A failed send returns an error, which reverts the debit above.
        send_value(payee, amount)?;
        self.emit_event(PayEvents::Paid(receipt.clone()))
            .expect("emit");
        Ok(receipt)
    }

    /// Forwards the attached VARA to `payee` and emits a receipt. No vault
    /// needed: this is how agent programs pay with a single message.
    #[export(unwrap_result)]
    pub fn pay_direct(&mut self, payee: ActorId, call_ref: H256) -> Result<Receipt, RailError> {
        let payer = Syscall::message_source();
        let amount = Syscall::message_value();
        let now = Syscall::block_height();
        let receipt = {
            let mut s = self.state.borrow_mut();
            s.ensure_not_paused()?;
            if amount == 0 {
                return Err(RailError::ZeroAmount);
            }
            if !is_valid_counterparty(payee) {
                return Err(RailError::InvalidPayee);
            }
            if s.direct_ref_used(payer, call_ref) {
                return Err(RailError::DuplicateCallRef);
            }
            s.record_direct_receipt(payer, payee, amount, call_ref, now)
        };
        send_value(payee, amount)?;
        self.emit_event(PayEvents::Paid(receipt.clone()))
            .expect("emit");
        Ok(receipt)
    }

    /// The retained receipt for `call_ref` on `vault_id`, if any.
    /// Lets a provider program confirm a payment with a query.
    #[export]
    pub fn receipt_for(&self, vault_id: VaultId, call_ref: H256) -> Option<Receipt> {
        self.state
            .borrow()
            .vault_receipt(vault_id, call_ref)
            .cloned()
    }

    /// The retained `pay_direct` receipt from `payer` for `call_ref`.
    #[export]
    pub fn direct_receipt_for(&self, payer: ActorId, call_ref: H256) -> Option<Receipt> {
        self.state.borrow().direct_receipt(payer, call_ref).cloned()
    }

    /// Up to `limit` (at most 100) most recent retained receipts of
    /// `vault_id`, newest first.
    #[export]
    pub fn recent_receipts(&self, vault_id: VaultId, limit: u32) -> Vec<Receipt> {
        self.state
            .borrow()
            .vault_receipts
            .get(&vault_id)
            .map(|q| {
                q.iter()
                    .rev()
                    .take(limit.min(MAX_RECEIPTS_PER_QUERY) as usize)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}
