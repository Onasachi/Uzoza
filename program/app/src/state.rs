//! Program state shared by every service.
//!
//! All balances live here. Nothing off-chain is trusted for limits.

use sails_rs::{
    collections::{BTreeMap, VecDeque},
    prelude::*,
};

pub type VaultId = u64;
pub type ReceiptId = u64;
pub type TabId = u64;

/// Most payees a single mandate may whitelist.
pub const MAX_PAYEES: usize = 32;

/// How long a receipt (and its `call_ref`) is kept in state: about one day
/// at Vara's 3-second blocks. Older receipts live on only as events.
pub const RECEIPT_RETENTION_BLOCKS: u32 = 28_800;

/// Hard ceiling on receipts kept in state, so program memory stays bounded
/// even under heavy load. When full, the oldest receipt is pruned first.
pub const MAX_RETAINED_RECEIPTS: usize = 20_000;

/// Business errors returned to callers. Every rejected call reverts all
/// state changes it made.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailError {
    /// The program is paused: new deposits and payments are refused.
    Paused,
    /// No vault with this id.
    VaultNotFound,
    /// Caller is not the owner of this vault.
    NotVaultOwner,
    /// A deposit or create call carried no value.
    ZeroAmount,
    /// The deposit would take the vault above the beta per-vault cap.
    VaultCapExceeded,
    /// The vault's free balance does not cover the amount.
    InsufficientBalance,
    /// A value transfer must be zero or at least the existential deposit.
    BelowExistentialDeposit,
    /// Caller is not the admin, or the admin role was renounced.
    NotAdmin,
    /// The runtime refused to send the value.
    TransferFailed,
    /// No mandate for this agent on this vault.
    MandateNotFound,
    /// The mandate's `expires_at` block has passed.
    MandateExpired,
    /// The mandate is malformed (zero caps, zero period, expiry in the past,
    /// per-payment cap above period cap, or too many payees).
    InvalidMandate,
    /// The payee is not on the mandate's whitelist.
    PayeeNotAllowed,
    /// The amount is above the mandate's per-payment cap.
    PerPaymentCapExceeded,
    /// The amount does not fit in what is left of the period budget.
    PeriodBudgetExceeded,
    /// This `call_ref` was already used on this vault.
    DuplicateCallRef,
    /// The caller is the vault owner; owners cannot be agents on their own vault.
    OwnerCannotBeAgent,
    /// Value was attached to a call that does not take value.
    UnexpectedValue,
    /// Arithmetic overflow.
    Overflow,
}

pub type RailResult<T> = Result<T, RailError>;

/// One owner's pot of VARA.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultInfo {
    pub owner: ActorId,
    /// Free balance: what can be paid out or withdrawn right now.
    pub balance: u128,
    /// Amount reserved in open tabs. Counted separately so the invariant
    /// `sum(balance + reserved) == program balance` stays checkable.
    pub reserved: u128,
}

/// What an agent key may spend from one vault.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateRecord {
    /// The most a single payment can move.
    pub per_payment_cap: u128,
    /// Budget per period.
    pub period_cap: u128,
    /// Period length in blocks. Rolls over lazily on the next payment.
    pub period_blocks: u32,
    /// Block number after which the agent key stops working.
    pub expires_at: u32,
    /// Whitelisted payee accounts or program ids, at most [`MAX_PAYEES`].
    pub payees: Vec<ActorId>,
    /// Block the current period started at.
    pub period_start: u32,
    /// Amount spent in the current period.
    pub spent_in_period: u128,
}

/// Mandate fields the owner chooses when granting.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateTerms {
    pub per_payment_cap: u128,
    pub period_cap: u128,
    pub period_blocks: u32,
    pub expires_at: u32,
    pub payees: Vec<ActorId>,
}

#[sails_type]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiptKind {
    /// `pay` from a vault by an agent key.
    Pay,
    /// `pay_direct` with attached value, no vault.
    Direct,
    /// `draw` from a tab by a provider.
    Draw,
}

/// The record of one payment. Mirrored by the `Paid` / `Drawn` events.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub id: ReceiptId,
    pub kind: ReceiptKind,
    /// `None` for `pay_direct`.
    pub vault_id: Option<VaultId>,
    /// Who signed the payment: agent key, direct payer, or the provider for draws.
    pub agent: ActorId,
    pub payee: ActorId,
    pub amount: u128,
    pub call_ref: H256,
    pub block: u32,
}

/// The whole program state.
pub struct RailState {
    pub admin: Option<ActorId>,
    pub paused: bool,
    /// Beta per-vault deposit cap. Set once at deploy; there is no setter.
    pub vault_cap: u128,
    pub next_vault_id: VaultId,
    pub vaults: BTreeMap<VaultId, VaultInfo>,
    pub mandates: BTreeMap<(VaultId, ActorId), MandateRecord>,
    pub next_receipt_id: ReceiptId,
    /// Recent receipts, oldest first.
    pub receipts: VecDeque<Receipt>,
    /// Index of recent `call_ref`s per vault (or per direct payer), for
    /// replay protection and lookups. Pruned together with `receipts`.
    pub call_refs: BTreeMap<(Option<VaultId>, ActorId, H256), ReceiptId>,
}

impl RailState {
    pub fn new(admin: ActorId, vault_cap: u128) -> Self {
        Self {
            admin: Some(admin),
            paused: false,
            vault_cap,
            next_vault_id: 1,
            vaults: BTreeMap::new(),
            mandates: BTreeMap::new(),
            next_receipt_id: 1,
            receipts: VecDeque::new(),
            call_refs: BTreeMap::new(),
        }
    }

    pub fn ensure_not_paused(&self) -> RailResult<()> {
        if self.paused {
            Err(RailError::Paused)
        } else {
            Ok(())
        }
    }

    pub fn vault(&self, id: VaultId) -> RailResult<&VaultInfo> {
        self.vaults.get(&id).ok_or(RailError::VaultNotFound)
    }

    pub fn vault_mut(&mut self, id: VaultId) -> RailResult<&mut VaultInfo> {
        self.vaults.get_mut(&id).ok_or(RailError::VaultNotFound)
    }

    pub fn owned_vault_mut(&mut self, id: VaultId, caller: ActorId) -> RailResult<&mut VaultInfo> {
        let vault = self.vault_mut(id)?;
        if vault.owner != caller {
            return Err(RailError::NotVaultOwner);
        }
        Ok(vault)
    }

    /// Sum of every vault's free and reserved balance: what the program owes
    /// its owners. Must always equal the program's own balance.
    pub fn total_owed(&self) -> u128 {
        self.vaults
            .values()
            .map(|v| v.balance.saturating_add(v.reserved))
            .fold(0u128, |acc, x| acc.saturating_add(x))
    }

    /// Key used for `call_ref` replay protection. Vault payments are scoped
    /// to the vault; direct payments are scoped to the payer.
    pub fn call_ref_key(
        vault_id: Option<VaultId>,
        payer: ActorId,
        call_ref: H256,
    ) -> (Option<VaultId>, ActorId, H256) {
        match vault_id {
            Some(_) => (vault_id, ActorId::zero(), call_ref),
            None => (None, payer, call_ref),
        }
    }

    /// Drops receipts older than the retention window, and the oldest ones
    /// beyond the hard cap.
    pub fn prune_receipts(&mut self, now: u32) {
        while let Some(front) = self.receipts.front() {
            let too_old = now.saturating_sub(front.block) > RECEIPT_RETENTION_BLOCKS;
            let too_many = self.receipts.len() >= MAX_RETAINED_RECEIPTS;
            if !(too_old || too_many) {
                break;
            }
            let r = self.receipts.pop_front().expect("front exists");
            let payer = r.agent;
            self.call_refs
                .remove(&Self::call_ref_key(r.vault_id, payer, r.call_ref));
        }
    }

    /// Stores a receipt and returns it. Caller has already checked the
    /// `call_ref` is unused.
    pub fn record_receipt(
        &mut self,
        kind: ReceiptKind,
        vault_id: Option<VaultId>,
        agent: ActorId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
        block: u32,
    ) -> Receipt {
        self.prune_receipts(block);
        let id = self.next_receipt_id;
        self.next_receipt_id += 1;
        let receipt = Receipt {
            id,
            kind,
            vault_id,
            agent,
            payee,
            amount,
            call_ref,
            block,
        };
        self.call_refs
            .insert(Self::call_ref_key(vault_id, agent, call_ref), id);
        self.receipts.push_back(receipt.clone());
        receipt
    }

    pub fn call_ref_used(&self, vault_id: Option<VaultId>, payer: ActorId, call_ref: H256) -> bool {
        self.call_refs
            .contains_key(&Self::call_ref_key(vault_id, payer, call_ref))
    }
}

/// Sends `amount` to `to` with zero gas. For a user account Vara delivers the
/// value at once and skips the mailbox.
pub fn send_value(to: ActorId, amount: u128) -> RailResult<()> {
    if amount == 0 {
        return Ok(());
    }
    ensure_transferable(amount)?;
    sails_rs::gstd::msg::send_bytes_with_gas(to, [], 0, amount)
        .map(|_| ())
        .map_err(|_| RailError::TransferFailed)
}

/// A non-zero value transfer must be at least the existential deposit.
pub fn ensure_transferable(amount: u128) -> RailResult<()> {
    if amount != 0 && amount < Syscall::env_vars().existential_deposit {
        Err(RailError::BelowExistentialDeposit)
    } else {
        Ok(())
    }
}
