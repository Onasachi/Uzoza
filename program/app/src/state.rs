//! Program state shared by every service.
//!
//! All balances live here. Nothing off-chain is trusted for limits.
//!
//! Every collection is bounded, so no caller can grow program memory without
//! limit: vaults per owner, agents per vault, payees per mandate, and receipts
//! kept per vault and for direct payments all have hard caps.

use core::any::Any;
use sails_rs::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    prelude::*,
};

pub type VaultId = u64;
pub type ReceiptId = u64;
pub type TabId = u64;

/// Most payees a single mandate may whitelist.
pub const MAX_PAYEES: usize = 32;
/// Most vaults one owner may hold at a time.
pub const MAX_VAULTS_PER_OWNER: usize = 16;
/// Most agent keys with a mandate on one vault.
pub const MAX_AGENTS_PER_VAULT: usize = 16;
/// How long a receipt (and its `call_ref`) is kept in state: about one day
/// at Vara's 3-second blocks. Older receipts live on only as events.
pub const RECEIPT_RETENTION_BLOCKS: u32 = 28_800;
/// Receipts kept per vault. Each vault has its own ring, so traffic on one
/// vault can never evict another vault's receipts or replay records.
pub const MAX_RECEIPTS_PER_VAULT: usize = 128;
/// Receipts kept for `pay_direct`, across all payers.
pub const MAX_DIRECT_RECEIPTS: usize = 4_096;
/// Most expired receipts dropped per new receipt. Receipts are recorded in
/// reply hooks, which run on a fixed gas budget (`REPLY_DEPOSIT`), so
/// pruning must be bounded: a backlog drains a few at a time instead of all
/// at once. The ring caps still hold, since a full ring always drops one.
pub const MAX_PRUNE_PER_RECEIPT: usize = 8;
/// Most tabs open on one vault at a time.
pub const MAX_OPEN_TABS_PER_VAULT: usize = 16;
/// Most tokens the registry can hold. Bounded so the registry cannot grow
/// without limit; the admin can only add, never remove.
pub const MAX_TOKENS: usize = 16;

/// What a vault holds. Every amount on a vault, its mandates, tabs and
/// receipts is in this asset's smallest unit.
#[sails_type]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asset {
    /// Native VARA (12 decimals).
    Vara,
    /// A registered VFT token program, such as WUSDT or WUSDC.
    Token(ActorId),
}

/// A token the rail accepts.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenInfo {
    pub token: ActorId,
    /// Per-vault deposit cap in the token's smallest unit. Raise-only.
    pub vault_cap: u128,
}

/// Business errors returned to callers. A call that returns one of these
/// makes no state change and moves no value.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailError {
    /// The program is paused: new deposits and payments are refused.
    Paused,
    /// No vault with this id.
    VaultNotFound,
    /// Caller is not the owner of this vault.
    NotVaultOwner,
    /// The call needs a non-zero amount (or attached value).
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
    /// The mandate terms are malformed: a zero cap or period, an expiry in
    /// the past, a per-payment cap above the period or lifetime cap, or no
    /// payees / too many payees.
    InvalidMandate,
    /// The payee is not on the mandate's whitelist.
    PayeeNotAllowed,
    /// The amount is above the mandate's per-payment cap.
    PerPaymentCapExceeded,
    /// The amount does not fit in what is left of the period budget.
    PeriodBudgetExceeded,
    /// This `call_ref` was already used on this vault (or by this payer).
    DuplicateCallRef,
    /// The vault owner cannot also be an agent on their own vault.
    OwnerCannotBeAgent,
    /// Value was attached to a call that does not take value.
    UnexpectedValue,
    /// Arithmetic overflow.
    Overflow,
    /// The owner already holds the maximum number of vaults.
    TooManyVaults,
    /// The vault already has the maximum number of agents.
    TooManyAgents,
    /// The agent is the zero address or the rail program itself.
    InvalidAgent,
    /// A payee is the zero address or the rail program itself.
    InvalidPayee,
    /// The amount does not fit in what is left of the mandate's lifetime cap.
    LifetimeCapExceeded,
    /// The vault still holds funds, open tabs or payments in flight.
    VaultNotEmpty,
    /// No open tab with this id.
    TabNotFound,
    /// Only the tab's provider can draw from it.
    NotTabProvider,
    /// The tab's `expires_at` block has passed; it can only be closed.
    TabExpired,
    /// The tab terms are malformed: a zero limit or per-draw cap, a per-draw
    /// cap above the limit or the mandate's per-payment cap, or an expiry in
    /// the past or after the mandate's.
    InvalidTab,
    /// The draw is above the tab's per-draw cap.
    PerDrawCapExceeded,
    /// The draw does not fit in what is left of the tab.
    TabLimitExceeded,
    /// The vault already has the maximum number of open tabs.
    TooManyTabs,
    /// Only the vault owner, the agent that opened the tab or its provider
    /// can close it before it expires; after that, anyone can.
    TabCloseNotAllowed,
    /// There are no credits to claim.
    NoCredits,
    /// The caller is not the proposed admin.
    NotPendingAdmin,
    /// The proposed admin is the zero address, the rail itself, or the
    /// current admin.
    InvalidAdmin,
    /// The new deposit cap is not above the current one. The cap can only
    /// go up.
    CapNotRaised,
    /// The call is for a different asset than the vault holds (a VARA call
    /// on a token vault, or the reverse).
    WrongAsset,
    /// The token is not in the rail's registry.
    TokenNotAllowed,
    /// The token is already in the registry.
    TokenAlreadyAdded,
    /// The registry already holds the maximum number of tokens.
    TooManyTokens,
}

pub type RailResult<T> = Result<T, RailError>;

/// One owner's pot of a single asset.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultInfo {
    pub owner: ActorId,
    /// The vault's asset, fixed at creation.
    pub asset: Asset,
    /// Free balance: what can be paid out or withdrawn right now.
    pub balance: u128,
    /// Amount reserved in open tabs, including drawn but unsettled amounts.
    pub reserved: u128,
    /// Amount sent to payees whose delivery is not yet confirmed. It is
    /// re-credited to `balance` if the transfer bounces.
    pub in_flight: u128,
    /// Token deposits requested from the owner but not yet confirmed by the
    /// token. Not owned by the rail until confirmed; counts toward the cap.
    pub pending_in: u128,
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
    /// Most the agent can ever spend under this mandate, across all periods.
    pub lifetime_cap: u128,
    /// Block number from which the agent key stops working.
    pub expires_at: u32,
    /// Whitelisted payee accounts, sorted, at most [`MAX_PAYEES`].
    pub payees: Vec<ActorId>,
    /// Block the current period started at.
    pub period_start: u32,
    /// Amount spent in the current period.
    pub spent_in_period: u128,
    /// Amount spent over the mandate's life.
    pub spent_total: u128,
}

/// Mandate fields the owner chooses when granting.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateTerms {
    pub per_payment_cap: u128,
    pub period_cap: u128,
    pub period_blocks: u32,
    pub lifetime_cap: u128,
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
    /// What was paid. A provider must check this as well as the amount.
    pub asset: Asset,
    /// `None` for `pay_direct`.
    pub vault_id: Option<VaultId>,
    /// `Some` for tab draws.
    pub tab_id: Option<TabId>,
    /// Who signed the payment: agent key, direct payer, or the provider for draws.
    pub agent: ActorId,
    pub payee: ActorId,
    pub amount: u128,
    pub call_ref: H256,
    pub block: u32,
}

/// A metered tab: an amount reserved from a vault that one provider may
/// draw from, call by call.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    pub vault_id: VaultId,
    /// The vault's asset.
    pub asset: Asset,
    /// The vault owner or the agent key that opened it.
    pub opener: ActorId,
    pub provider: ActorId,
    /// Most the provider can draw in total.
    pub limit: u128,
    /// Most a single draw can take.
    pub per_draw_cap: u128,
    /// Total drawn so far.
    pub drawn: u128,
    /// Total paid out to the provider so far. `drawn - paid` is drawn but
    /// not yet paid: for VARA it is paid once it reaches the existential
    /// deposit; for tokens every draw goes straight to the provider's
    /// credits, so it is always zero.
    pub paid: u128,
    pub opened_at: u32,
    /// Block from which draws are refused and anyone can close the tab.
    pub expires_at: u32,
    /// Whether a delayed message will close the tab at `expires_at`. If not
    /// (the opener did not attach enough gas), anyone can close it then.
    pub auto_close: bool,
}

impl TabInfo {
    pub fn unsettled(&self) -> u128 {
        self.drawn - self.paid
    }

    pub fn undrawn(&self) -> u128 {
        self.limit - self.drawn
    }

    pub fn is_expired(&self, now: u32) -> bool {
        now >= self.expires_at
    }
}

/// How a closed tab's funds were split.
#[sails_type]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSettlement {
    pub tab_id: TabId,
    pub vault_id: VaultId,
    pub asset: Asset,
    pub provider: ActorId,
    pub drawn: u128,
    /// Undrawn amount, back in the vault's free balance.
    pub returned_to_vault: u128,
    /// Drawn but unpaid amount paid to the provider in this reply (only
    /// when the provider itself closes and it is at least the existential
    /// deposit).
    pub paid_to_provider: u128,
    /// Drawn but unpaid amount added to the provider's claimable credits.
    pub credited_to_provider: u128,
}

/// The whole program state.
pub struct RailState {
    pub admin: Option<ActorId>,
    /// Proposed next admin, waiting to accept.
    pub pending_admin: Option<ActorId>,
    pub paused: bool,
    /// Beta per-vault deposit cap for VARA vaults. Set at deploy; the admin
    /// can only raise it.
    pub vault_cap: u128,
    /// Accepted tokens and their per-vault caps. The admin can add tokens
    /// and raise caps, never remove a token or lower a cap, so no vault can
    /// be stranded.
    pub tokens: BTreeMap<ActorId, u128>,
    pub next_vault_id: VaultId,
    pub vaults: BTreeMap<VaultId, VaultInfo>,
    pub vaults_by_owner: BTreeMap<ActorId, BTreeSet<VaultId>>,
    pub mandates: BTreeMap<(VaultId, ActorId), MandateRecord>,
    pub next_receipt_id: ReceiptId,
    /// Recent receipts per vault, oldest first.
    pub vault_receipts: BTreeMap<VaultId, VecDeque<Receipt>>,
    /// `call_ref`s of payments that have left the program but are not yet
    /// confirmed. They count as used, so a payment cannot be sent twice.
    pub pending_refs: BTreeSet<(VaultId, H256)>,
    /// `pay_direct` payments in flight, by payer and `call_ref`.
    pub pending_direct: BTreeSet<(ActorId, H256)>,
    /// Recent `pay_direct` receipts, oldest first.
    pub direct_receipts: VecDeque<Receipt>,
    /// Index of `direct_receipts` by payer and `call_ref`.
    pub direct_index: BTreeMap<(ActorId, H256), ReceiptId>,
    pub next_tab_id: TabId,
    pub tabs: BTreeMap<TabId, TabInfo>,
    pub tabs_by_vault: BTreeMap<VaultId, BTreeSet<TabId>>,
    /// Open tabs per provider, so a provider can find the tabs opened for it.
    pub tabs_by_provider: BTreeMap<ActorId, BTreeSet<TabId>>,
    /// What providers can claim, per asset: VARA drawn from closed tabs
    /// that was too small to pay out at the time, and every token draw.
    /// Each provider claims its own; nobody else can move them.
    pub credits: BTreeMap<(ActorId, Asset), u128>,
}

/// Smallest and largest possible actor ids, for range scans over
/// `(VaultId, ActorId)` keys.
const ACTOR_MIN: ActorId = ActorId::zero();
const ACTOR_MAX: ActorId = ActorId::new([0xff; 32]);

impl RailState {
    pub fn new(admin: ActorId, vault_cap: u128, tokens: Vec<TokenInfo>) -> Self {
        Self {
            admin: Some(admin),
            pending_admin: None,
            paused: false,
            vault_cap,
            tokens: tokens.into_iter().map(|t| (t.token, t.vault_cap)).collect(),
            next_vault_id: 1,
            vaults: BTreeMap::new(),
            vaults_by_owner: BTreeMap::new(),
            mandates: BTreeMap::new(),
            next_receipt_id: 1,
            vault_receipts: BTreeMap::new(),
            pending_refs: BTreeSet::new(),
            pending_direct: BTreeSet::new(),
            direct_receipts: VecDeque::new(),
            direct_index: BTreeMap::new(),
            next_tab_id: 1,
            tabs: BTreeMap::new(),
            tabs_by_vault: BTreeMap::new(),
            tabs_by_provider: BTreeMap::new(),
            credits: BTreeMap::new(),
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

    pub fn vault_count_of(&self, owner: ActorId) -> usize {
        self.vaults_by_owner.get(&owner).map_or(0, |s| s.len())
    }

    /// Agents holding a mandate on `vault_id`, in key order.
    pub fn agents_of(&self, vault_id: VaultId) -> impl Iterator<Item = ActorId> + '_ {
        self.mandates
            .range((vault_id, ACTOR_MIN)..=(vault_id, ACTOR_MAX))
            .map(|((_, agent), _)| *agent)
    }

    /// What the program owes in `asset`: every vault's free and reserved
    /// balance plus every provider's unclaimed credits. At rest it equals
    /// the program's own balance of that asset.
    pub fn total_owed(&self, asset: Asset) -> u128 {
        let vaults = self
            .vaults
            .values()
            .filter(|v| v.asset == asset)
            .map(|v| v.balance.saturating_add(v.reserved))
            .fold(0u128, |acc, x| acc.saturating_add(x));
        self.credits
            .iter()
            .filter(|((_, a), _)| *a == asset)
            .fold(vaults, |acc, (_, x)| acc.saturating_add(*x))
    }

    /// The per-vault cap for `asset`, or `TokenNotAllowed`.
    pub fn cap_of(&self, asset: Asset) -> RailResult<u128> {
        match asset {
            Asset::Vara => Ok(self.vault_cap),
            Asset::Token(t) => self.tokens.get(&t).copied().ok_or(RailError::TokenNotAllowed),
        }
    }

    /// Adds `amount` to `provider`'s credits in `asset`.
    pub fn credit(&mut self, provider: ActorId, asset: Asset, amount: u128) {
        if amount > 0 {
            *self.credits.entry((provider, asset)).or_default() += amount;
        }
    }

    /// Takes `amount` back out of `who`'s credits in `asset`, if they hold
    /// that much. Returns whether it did.
    pub fn take_credit(&mut self, who: ActorId, asset: Asset, amount: u128) -> bool {
        let key = (who, asset);
        match self.credits.get_mut(&key) {
            Some(c) if *c >= amount => {
                *c -= amount;
                if *c == 0 {
                    self.credits.remove(&key);
                }
                true
            }
            _ => false,
        }
    }

    pub fn open_tab_count(&self, vault_id: VaultId) -> usize {
        self.tabs_by_vault.get(&vault_id).map_or(0, |s| s.len())
    }

    /// Closes a tab: the undrawn amount goes back to the vault, and the
    /// drawn but unpaid amount is paid to the provider in the reply if
    /// `pay_provider_now` and it is at least the existential deposit, or
    /// otherwise added to the provider's credits. Moves no value itself;
    /// the caller sends `paid_to_provider` in its reply.
    pub fn settle_tab(
        &mut self,
        tab_id: TabId,
        pay_provider_now: bool,
    ) -> RailResult<TabSettlement> {
        let tab = self.tabs.remove(&tab_id).ok_or(RailError::TabNotFound)?;
        if let Some(set) = self.tabs_by_vault.get_mut(&tab.vault_id) {
            set.remove(&tab_id);
            if set.is_empty() {
                self.tabs_by_vault.remove(&tab.vault_id);
            }
        }
        if let Some(set) = self.tabs_by_provider.get_mut(&tab.provider) {
            set.remove(&tab_id);
            if set.is_empty() {
                self.tabs_by_provider.remove(&tab.provider);
            }
        }
        let undrawn = tab.undrawn();
        let unsettled = tab.unsettled();
        let vault = self
            .vaults
            .get_mut(&tab.vault_id)
            .expect("a vault with open tabs cannot be closed");
        vault.reserved -= undrawn + unsettled;
        vault.balance += undrawn;
        // Only VARA can travel in a reply; token amounts always go to credits.
        let pay_now = pay_provider_now
            && tab.asset == Asset::Vara
            && ensure_transferable(unsettled).is_ok();
        let (paid_to_provider, credited_to_provider) = if pay_now {
            (unsettled, 0)
        } else {
            (0, unsettled)
        };
        self.credit(tab.provider, tab.asset, credited_to_provider);
        Ok(TabSettlement {
            tab_id,
            vault_id: tab.vault_id,
            asset: tab.asset,
            provider: tab.provider,
            drawn: tab.drawn,
            returned_to_vault: undrawn,
            paid_to_provider,
            credited_to_provider,
        })
    }

    /// Whether `call_ref` was used on `vault_id` within the retention window,
    /// or belongs to a payment still in flight.
    pub fn vault_ref_used(&self, vault_id: VaultId, call_ref: H256) -> bool {
        self.pending_refs.contains(&(vault_id, call_ref))
            || self
                .vault_receipts
                .get(&vault_id)
                .is_some_and(|q| q.iter().any(|r| r.call_ref == call_ref))
    }

    pub fn vault_receipt(&self, vault_id: VaultId, call_ref: H256) -> Option<&Receipt> {
        self.vault_receipts
            .get(&vault_id)?
            .iter()
            .rev()
            .find(|r| r.call_ref == call_ref)
    }

    pub fn direct_ref_used(&self, payer: ActorId, call_ref: H256) -> bool {
        self.pending_direct.contains(&(payer, call_ref))
            || self.direct_index.contains_key(&(payer, call_ref))
    }

    pub fn direct_receipt(&self, payer: ActorId, call_ref: H256) -> Option<&Receipt> {
        let id = *self.direct_index.get(&(payer, call_ref))?;
        // Receipt ids are shared with vault receipts, so the ids in this ring
        // increase but have gaps: search, don't index.
        let at = self.direct_receipts.binary_search_by_key(&id, |r| r.id).ok()?;
        self.direct_receipts.get(at)
    }

    fn next_receipt(&mut self) -> ReceiptId {
        let id = self.next_receipt_id;
        self.next_receipt_id += 1;
        id
    }

    /// Stores a receipt for a vault payment or draw and returns it. The
    /// caller has already checked that `call_ref` is unused.
    #[allow(clippy::too_many_arguments)]
    pub fn record_vault_receipt(
        &mut self,
        kind: ReceiptKind,
        asset: Asset,
        vault_id: VaultId,
        tab_id: Option<TabId>,
        agent: ActorId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
        block: u32,
    ) -> Receipt {
        let id = self.next_receipt();
        let receipt = Receipt {
            id,
            kind,
            asset,
            vault_id: Some(vault_id),
            tab_id,
            agent,
            payee,
            amount,
            call_ref,
            block,
        };
        let ring = self.vault_receipts.entry(vault_id).or_default();
        let mut pruned = 0;
        while let Some(front) = ring.front() {
            let full = ring.len() >= MAX_RECEIPTS_PER_VAULT;
            let too_old = block.saturating_sub(front.block) > RECEIPT_RETENTION_BLOCKS;
            if !(full || (too_old && pruned < MAX_PRUNE_PER_RECEIPT)) {
                break;
            }
            ring.pop_front();
            pruned += 1;
        }
        ring.push_back(receipt.clone());
        receipt
    }

    /// Stores a receipt for a `pay_direct` and returns it. The caller has
    /// already checked that `call_ref` is unused by this payer.
    pub fn record_direct_receipt(
        &mut self,
        asset: Asset,
        payer: ActorId,
        payee: ActorId,
        amount: u128,
        call_ref: H256,
        block: u32,
    ) -> Receipt {
        let mut pruned = 0;
        while let Some(front) = self.direct_receipts.front() {
            let full = self.direct_receipts.len() >= MAX_DIRECT_RECEIPTS;
            let too_old = block.saturating_sub(front.block) > RECEIPT_RETENTION_BLOCKS;
            if !(full || (too_old && pruned < MAX_PRUNE_PER_RECEIPT)) {
                break;
            }
            if let Some(old) = self.direct_receipts.pop_front() {
                self.direct_index.remove(&(old.agent, old.call_ref));
            }
            pruned += 1;
        }
        let id = self.next_receipt();
        let receipt = Receipt {
            id,
            kind: ReceiptKind::Direct,
            asset,
            vault_id: None,
            tab_id: None,
            agent: payer,
            payee,
            amount,
            call_ref,
            block,
        };
        self.direct_index.insert((payer, call_ref), id);
        self.direct_receipts.push_back(receipt.clone());
        receipt
    }

    /// Removes a vault and everything keyed by it. The caller has checked
    /// that it holds nothing.
    pub fn remove_vault(&mut self, vault_id: VaultId) {
        if let Some(v) = self.vaults.remove(&vault_id)
            && let Some(set) = self.vaults_by_owner.get_mut(&v.owner)
        {
            set.remove(&vault_id);
            if set.is_empty() {
                self.vaults_by_owner.remove(&v.owner);
            }
        }
        debug_assert_eq!(self.open_tab_count(vault_id), 0);
        let agents: Vec<ActorId> = self.agents_of(vault_id).collect();
        for agent in agents {
            self.mandates.remove(&(vault_id, agent));
        }
        self.vault_receipts.remove(&vault_id);
    }
}

/// An actor that can receive value from the rail: not the zero address and
/// not the rail itself (value sent to itself would be stranded).
pub fn is_valid_counterparty(who: ActorId) -> bool {
    who != ActorId::zero() && who != Syscall::program_id()
}

/// Gas reserved, from the caller's gas when a message is sent, for the
/// rail's reply hook. The hook settles the books (see `send_settled`), so it
/// must always fit: measured use is in `tests/costs.rs`, and the unused part
/// is returned to the caller.
pub const REPLY_DEPOSIT: u64 = 3_000_000_000;

/// The reply to a message the rail sent.
pub struct Reply {
    /// The reply code was a success (the destination ran, or accepted the
    /// value). An error reply means its state is unchanged.
    pub success: bool,
    pub payload: Vec<u8>,
    /// Value that came back with the reply (a bounced VARA transfer).
    pub value: u128,
}

/// The program state, for a reply hook.
pub fn for_hook(state: &RefCell<RailState>) -> &'static RefCell<RailState> {
    // SAFETY: the Sails program, and the state inside it, lives in a static
    // for the program's whole life, and Gear runs one message at a time.
    unsafe { &*(state as *const RefCell<RailState>) }
}

/// Results computed by reply hooks, waiting for the call that sent the
/// message to read them, plus their insertion order and block so stale
/// entries can be dropped.
struct Settled {
    results: BTreeMap<MessageId, Box<dyn Any>>,
    order: VecDeque<(u32, MessageId)>,
}

/// A result older than this has no reader left: the waiting call times
/// out after 100 blocks (gstd's default) or has already read it.
const SETTLED_KEEP_BLOCKS: u32 = 200;
/// Most stale results dropped per new one, to keep hooks' work bounded.
const MAX_SETTLED_PRUNE: usize = 4;

static mut SETTLED: Option<Settled> = None;

#[allow(static_mut_refs)]
fn settled() -> &'static mut Settled {
    // SAFETY: Gear programs are single-threaded; no reference outlives a call.
    unsafe {
        SETTLED.get_or_insert_with(|| Settled {
            results: BTreeMap::new(),
            order: VecDeque::new(),
        })
    }
}

impl Settled {
    fn insert(&mut self, id: MessageId, result: Box<dyn Any>) {
        let now = Syscall::block_height();
        for _ in 0..MAX_SETTLED_PRUNE {
            match self.order.front() {
                Some((at, old)) if now.saturating_sub(*at) > SETTLED_KEEP_BLOCKS => {
                    self.results.remove(old);
                    self.order.pop_front();
                }
                _ => break,
            }
        }
        self.results.insert(id, result);
        self.order.push_back((now, id));
    }

    fn take(&mut self, id: &MessageId) -> Option<Box<dyn Any>> {
        // Its `order` entry is dropped later by `insert`.
        self.results.remove(id)
    }
}

/// Sends a message and settles its effect on the books in the **reply
/// hook**, never in the code after the `await`.
///
/// The code after an `await` runs on whatever gas the caller's message has
/// left. If that runs out, Gear reverts only that part, while everything
/// before the `await` is already committed. Settling there could leave
/// funds marked in flight or pending forever. The reply hook instead runs
/// on `REPLY_DEPOSIT`, reserved when the message is sent: if the caller
/// cannot afford it, the send fails before anything is committed. The hook
/// also runs if the reply arrives after the caller stopped waiting.
///
/// `settle` gets the reply (always `Some`). It must not panic. Returns its
/// result, or `None` if the reply has not arrived yet; it is settled when
/// it does.
///
/// If sending fails, this panics. `gstd` sends the message first and only
/// then reserves the reply deposit, so its error does not tell whether the
/// message (and its value) left. A panic before the first `await` reverts
/// the whole call, outgoing message included, so either way nothing moved.
pub async fn send_settled<R: 'static>(
    destination: ActorId,
    payload: Vec<u8>,
    gas_limit: Option<u64>,
    value: u128,
    settle: impl FnOnce(Option<Reply>) -> R + 'static,
) -> Option<R> {
    use sails_rs::gstd::msg;
    let sent = match gas_limit {
        Some(gas) => msg::send_bytes_with_gas_for_reply(destination, payload, gas, value, REPLY_DEPOSIT),
        None => msg::send_bytes_for_reply(destination, payload, value, REPLY_DEPOSIT),
    };
    // See above: never treat a failed send as "not sent".
    let future = sent.expect("could not send with a reply deposit: attach more gas");
    let id = future.waiting_reply_to;
    let future = future
        .handle_reply(move || {
            let reply = Reply {
                success: msg::reply_code().is_ok_and(|c| c.is_success()),
                payload: msg::load_bytes().unwrap_or_default(),
                value: msg::value(),
            };
            let result = settle(Some(reply));
            settled().insert(id, Box::new(result));
        })
        .expect("reply deposit is non-zero");
    let _ = future.await;
    settled()
        .take(&id)
        .and_then(|r| r.downcast::<R>().ok())
        .map(|r| *r)
}

/// How much of a VARA transfer of `amount` came back. For a user account
/// Vara delivers the value at once, so nothing comes back; a destination
/// that cannot take it (a program cannot run on zero gas) returns it with
/// the error reply. Never credits back more than was sent.
pub fn vara_returned(amount: u128, reply: Option<&Reply>) -> u128 {
    match reply {
        None => amount,
        Some(r) => r.value.min(amount),
    }
}

/// A non-zero value transfer must be at least the existential deposit.
pub fn ensure_transferable(amount: u128) -> RailResult<()> {
    if amount != 0 && amount < Syscall::env_vars().existential_deposit {
        Err(RailError::BelowExistentialDeposit)
    } else {
        Ok(())
    }
}

/// Fails if the current message carries value.
pub fn ensure_no_value() -> RailResult<()> {
    if Syscall::message_value() != 0 {
        Err(RailError::UnexpectedValue)
    } else {
        Ok(())
    }
}
