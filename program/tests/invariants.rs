//! Randomized invariant tests: random sequences of every operation, checked
//! after every step.
//!
//! The generator is role-aware: it reads the chain to pick, most of the
//! time, the caller that holds the right role (the vault's owner, an agent
//! with a mandate on it, the tab's provider) and amounts that fit, and the
//! rest of the time a wrong caller or an out-of-range amount. Each seed must
//! reach a minimum number of successful payments, draws, bounces and so on,
//! so the money paths are really exercised.
//!
//! Invariants, after every step:
//! 1. Solvency: the program's balance equals `total_owed` (vault balances,
//!    reservations and provider credits). Nothing is ever owed that is not
//!    held, and nothing is ever stranded.
//! 2. No call ever traps: every failure is a business error.
//! 3. Each vault's `reserved` equals the unpaid limits of its open tabs,
//!    every tab has `paid <= drawn <= limit` and less than ED unpaid, and
//!    nothing is left in flight between calls.
//! 4. No mandate has spent more than its period or lifetime cap.
//!
//! At the end every tab and vault is closed and every credit claimed: all
//! value must come back out.

mod common;

use common::*;
use sails_rs::prelude::*;
use std::collections::BTreeMap;
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    pay::{Pay as _, PayOutcome},
    tab::Tab as _,
    vault::Vault as _,
};

/// Small deterministic PRNG (xorshift64*), so failures are reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
    /// Any amount, weighted towards the edges: dust, ED - 1, exactly ED,
    /// tenths of a VARA, a few VARA, a lot.
    fn edge_amount(&mut self) -> u128 {
        match self.below(7) {
            0 => 1 + self.below(ED as u64 - 1) as u128,
            1 => ED - 1,
            2 => ED,
            3 => VARA / 10 * (1 + self.below(15)) as u128,
            4 => VARA * (1 + self.below(5)) as u128,
            5 => VARA * (10 + self.below(90)) as u128,
            _ => VAULT_CAP + VARA,
        }
    }
    /// Value attached to a message. Vara refuses any extrinsic or message
    /// carrying 0 < value < ED, so attached value is 0 or at least ED.
    fn attached(&mut self, max: u128) -> u128 {
        let a = self.edge_amount().min(max);
        if a < ED { ED } else { a }
    }
    /// An amount in `[ED, max]` most of the time, an edge amount otherwise.
    fn fitting(&mut self, max: u128) -> u128 {
        if max >= ED && self.chance(80) {
            ED + (self.next() as u128) % (max - ED + 1)
        } else {
            self.edge_amount()
        }
    }
}

const OWNERS: [u64; 2] = [OWNER, OWNER_2];
const AGENTS: [u64; 2] = [AGENT, AGENT_2];
const PROVIDERS: [u64; 2] = [PROVIDER, PROVIDER_2];
/// Accounts funded for gas, which can make calls.
const CALLERS: [u64; 8] = [
    OWNER, OWNER_2, AGENT, AGENT_2, PROVIDER, PROVIDER_2, STRANGER, ADMIN,
];
/// Every known account, including the unfunded PAYEE, as payees.
const EVERYONE: [u64; 9] = [
    OWNER, OWNER_2, AGENT, AGENT_2, PROVIDER, PROVIDER_2, STRANGER, ADMIN, PAYEE,
];

struct World {
    ctx: Ctx,
    program_payee: ActorId,
    /// Open vaults and their owners.
    vaults: BTreeMap<u64, u64>,
    next_ref: u64,
    /// Successful calls per operation, to check the run covered them.
    ok: BTreeMap<&'static str, u32>,
    /// Business errors per operation, printed to tune the generator.
    errs: BTreeMap<String, u32>,
}

impl World {
    fn miss<E: core::fmt::Debug>(&mut self, op: &str, e: &E) {
        *self.errs.entry(format!("{op}:{e:?}")).or_default() += 1;
    }

    fn hit(&mut self, op: &'static str) {
        *self.ok.entry(op).or_default() += 1;
    }

    fn call_ref(&mut self, rng: &mut Rng) -> H256 {
        // Mostly fresh refs, sometimes a recent one to exercise replays.
        if self.next_ref > 0 && rng.chance(10) {
            call_ref(self.next_ref - rng.below(self.next_ref.min(4)))
        } else {
            self.next_ref += 1;
            call_ref(self.next_ref)
        }
    }

    /// A tracked vault and its owner, or a missing one now and then.
    fn vault(&self, rng: &mut Rng) -> (u64, u64) {
        if self.vaults.is_empty() || rng.chance(5) {
            return (99_999, OWNER);
        }
        let i = rng.below(self.vaults.len() as u64) as usize;
        let (v, o) = self.vaults.iter().nth(i).unwrap();
        (*v, *o)
    }

    /// The right caller with probability `percent`, anyone otherwise.
    fn caller(&self, rng: &mut Rng, right: u64, percent: u64) -> u64 {
        if rng.chance(percent) {
            right
        } else {
            rng.pick(&CALLERS)
        }
    }
}

/// `(vault, agent)` pairs whose mandate has not expired.
async fn live_mandates(w: &World) -> Vec<(u64, ActorId)> {
    let q = w.ctx.as_(STRANGER);
    let mut out = vec![];
    for v in w.vaults.keys() {
        for agent in q.mandate().agents_of(*v).query().unwrap() {
            let live = q
                .mandate()
                .mandate(*v, agent)
                .query()
                .unwrap()
                .is_some_and(|m| !m.expired);
            if live {
                out.push((*v, agent));
            }
        }
    }
    out
}

/// Open tabs that have not expired, across all tracked vaults.
async fn live_tabs(w: &World) -> Vec<(u64, uzoza_rail_client::tab::TabInfo)> {
    let q = w.ctx.as_(STRANGER);
    let now = w.ctx.block();
    let mut out = vec![];
    for v in w.vaults.keys() {
        for (id, t) in q.tab().tabs_of(*v).query().unwrap() {
            if t.expires_at > now + 1 {
                out.push((id, t));
            }
        }
    }
    out
}

fn as_u64(who: ActorId) -> u64 {
    *EVERYONE
        .iter()
        .find(|c| ActorId::from(**c) == who)
        .expect("known actor")
}

/// Unwraps the transport result: a trap (anything but a business error)
/// fails the test.
fn no_trap<T, E: core::fmt::Debug>(step: usize, op: &str, r: Result<T, E>) -> T {
    match r {
        Ok(v) => v,
        Err(e) => unreachable!("step {step}: {op} trapped: {e:?}"),
    }
}

async fn step(w: &mut World, rng: &mut Rng, n: usize) {
    let block = w.ctx.block();
    let q = w.ctx.as_(STRANGER);
    let bucket = rng.below(26);
    match bucket {
        // Vaults.
        0 | 1 => {
            let owner = rng.pick(&OWNERS);
            // Mostly well-funded vaults, sometimes the bare minimum.
            let value = if rng.chance(70) {
                VARA * (20 + rng.below(180)) as u128
            } else {
                rng.attached(200 * VARA)
            };
            let r = w
                .ctx
                .as_(owner)
                .vault()
                .create_vault()
                .with_value(value)
                .await;
            if let Ok(id) = no_trap(n, "create_vault", r) {
                w.vaults.insert(id, owner);
                w.hit("create_vault");
            }
        }
        2 => {
            let (v, owner) = w.vault(rng);
            let who = w.caller(rng, owner, 80);
            let value = rng.attached(50 * VARA);
            let r = w.ctx.as_(who).vault().deposit(v).with_value(value).await;
            if no_trap(n, "deposit", r).is_ok() {
                w.hit("deposit");
            }
        }
        3 => {
            let (v, owner) = w.vault(rng);
            let who = w.caller(rng, owner, 80);
            let balance = q.vault().vault(v).query().unwrap().map_or(0, |i| i.balance);
            let amount = rng.fitting(balance);
            let r = w.ctx.as_(who).vault().withdraw(v, amount).await;
            if no_trap(n, "withdraw", r).is_ok() {
                w.hit("withdraw");
            }
        }
        4 if rng.chance(30) => {
            let (v, owner) = w.vault(rng);
            let who = w.caller(rng, owner, 80);
            let top_up = if rng.chance(30) { VARA } else { 0 };
            let r = w
                .ctx
                .as_(who)
                .vault()
                .close_vault(v)
                .with_value(top_up)
                .await;
            if no_trap(n, "close_vault", r).is_ok() {
                w.vaults.remove(&v);
                w.hit("close_vault");
            }
        }
        // Mandates.
        5 | 6 => {
            let (v, owner) = w.vault(rng);
            let who = w.caller(rng, owner, 85);
            let agent = rng.pick(&AGENTS);
            let mut payees = vec![PAYEE.into(), PROVIDER.into(), PROVIDER_2.into()];
            if rng.chance(50) {
                payees.push(w.program_payee);
            }
            let per = VARA * (1 + rng.below(5)) as u128;
            let terms = MandateTerms {
                per_payment_cap: per,
                period_cap: per * (1 + rng.below(6)) as u128,
                period_blocks: 1 + rng.below(60) as u32,
                lifetime_cap: per * (1 + rng.below(30)) as u128,
                expires_at: if rng.chance(90) {
                    block + 50 + rng.below(1_500) as u32
                } else {
                    block + rng.below(3) as u32
                },
                payees,
            };
            let r = w.ctx.as_(who).mandate().grant(v, agent.into(), terms).await;
            if no_trap(n, "grant", r).is_ok() {
                w.hit("grant");
            }
        }
        7 if rng.chance(30) => {
            let (v, owner) = w.vault(rng);
            let who = w.caller(rng, owner, 85);
            let agent = rng.pick(&AGENTS);
            let r = w.ctx.as_(who).mandate().revoke(v, agent.into()).await;
            if no_trap(n, "revoke", r).is_ok() {
                w.hit("revoke");
            }
        }
        // Payments.
        8..=12 => {
            let live = live_mandates(w).await;
            let (v, who) = if !live.is_empty() && rng.chance(85) {
                let (v, agent) = live[rng.below(live.len() as u64) as usize];
                (v, as_u64(agent))
            } else {
                (w.vault(rng).0, rng.pick(&CALLERS))
            };
            let status = q.mandate().mandate(v, who.into()).query().unwrap();
            let balance = q.vault().vault(v).query().unwrap().map_or(0, |i| i.balance);
            let (payee, cap) = match status {
                Some(s) if rng.chance(85) => {
                    let payees = &s.mandate.payees;
                    let p = payees[rng.below(payees.len() as u64) as usize];
                    (p, s.mandate.per_payment_cap)
                }
                _ => (rng.pick(&EVERYONE).into(), 5 * VARA),
            };
            let amount = rng.fitting(cap.min(balance));
            let cr = w.call_ref(rng);
            let r = w.ctx.as_(who).pay().pay(v, payee, amount, cr).await;
            match no_trap(n, "pay", r) {
                Ok(PayOutcome::Paid(_)) => w.hit("pay.paid"),
                Ok(PayOutcome::Bounced { .. }) => w.hit("pay.bounced"),
                Ok(PayOutcome::Pending) => std::panic!("step {n}: pay pending with ample gas"),
                Err(e) => w.miss("pay", &e),
            }
        }
        13 => {
            let who = rng.pick(&CALLERS);
            let payee = if rng.chance(30) {
                w.program_payee
            } else {
                PAYEE.into()
            };
            let value = rng.attached(20 * VARA);
            let cr = w.call_ref(rng);
            let r = w
                .ctx
                .as_(who)
                .pay()
                .pay_direct(payee, cr)
                .with_value(value)
                .await;
            match no_trap(n, "pay_direct", r) {
                Ok(PayOutcome::Paid(_)) => w.hit("pay_direct.paid"),
                Ok(PayOutcome::Bounced { .. }) => w.hit("pay_direct.bounced"),
                Ok(PayOutcome::Pending) => std::panic!("step {n}: pay_direct pending with ample gas"),
                Err(_) => {}
            }
        }
        // Tabs.
        14..=16 => {
            let live = live_mandates(w).await;
            let (v, opener) = if !live.is_empty() && rng.chance(50) {
                let (v, agent) = live[rng.below(live.len() as u64) as usize];
                (v, as_u64(agent))
            } else {
                let (v, owner) = w.vault(rng);
                (v, w.caller(rng, owner, 85))
            };
            let balance = q.vault().vault(v).query().unwrap().map_or(0, |i| i.balance);
            let limit = rng.fitting(balance.min(30 * VARA));
            let per_draw = if rng.chance(85) {
                (limit / (1 + rng.below(6)) as u128).clamp(1, 2 * VARA)
            } else {
                rng.edge_amount()
            };
            let provider = rng.pick(&PROVIDERS);
            let expires = block + 20 + rng.below(400) as u32;
            let r = w
                .ctx
                .as_(opener)
                .tab()
                .open_tab(v, provider.into(), limit, per_draw, expires)
                .await;
            if no_trap(n, "open_tab", r).is_ok() {
                w.hit("open_tab");
            }
        }
        17..=21 => {
            let tabs = live_tabs(w).await;
            let (tab_id, provider, per_draw) = if tabs.is_empty() || rng.chance(5) {
                (99_999, rng.pick(&PROVIDERS), VARA)
            } else {
                let (id, t) = &tabs[rng.below(tabs.len() as u64) as usize];
                (*id, as_u64(t.provider), t.per_draw_cap)
            };
            let who = w.caller(rng, provider, 85);
            let amount = if rng.chance(85) {
                1 + (rng.next() as u128) % per_draw
            } else {
                rng.edge_amount()
            };
            let cr = w.call_ref(rng);
            let r = w.ctx.as_(who).tab().draw(tab_id, amount, cr).await;
            match no_trap(n, "draw", r) {
                Ok(out) => {
                    w.hit("draw");
                    if out.paid_out > 0 {
                        w.hit("draw.paid_out");
                    }
                }
                Err(e) => w.miss("draw", &e),
            }
        }
        22 if rng.chance(60) => {
            let (v, owner) = w.vault(rng);
            let tabs = q.tab().tabs_of(v).query().unwrap();
            if let Some((id, t)) = tabs.first() {
                let who = match rng.below(4) {
                    0 => owner,
                    1 => as_u64(t.opener),
                    2 => as_u64(t.provider),
                    _ => rng.pick(&CALLERS),
                };
                let r = w.ctx.as_(who).tab().close_tab(*id).await;
                if no_trap(n, "close_tab", r).is_ok() {
                    w.hit("close_tab");
                }
            }
        }
        23 => {
            let who = if rng.chance(80) {
                rng.pick(&PROVIDERS)
            } else {
                rng.pick(&CALLERS)
            };
            let r = w.ctx.as_(who).tab().claim_credits().await;
            if no_trap(n, "claim_credits", r).is_ok() {
                w.hit("claim_credits");
            }
        }
        // Admin, rarely, and time.
        // A short pause episode: pause, one or two random steps (blocked
        // calls must fail cleanly, exits must still work), then unpause.
        24 if rng.chance(25) => {
            let who = w.caller(rng, ADMIN, 80);
            let r = w.ctx.as_(who).admin().pause().await;
            if no_trap(n, "pause", r).is_ok() {
                w.hit("pause");
                for _ in 0..1 + rng.below(2) {
                    Box::pin(step(w, rng, n)).await;
                }
                let r = w.ctx.as_(ADMIN).admin().unpause().await;
                no_trap(n, "unpause", r).expect("admin unpauses");
            }
        }
        _ => w.ctx.skip_blocks(1 + rng.below(6) as u32),
    }
}

async fn check_invariants(w: &World, n: usize) {
    let q = w.ctx.as_(STRANGER);
    // 3. The provider index holds open tabs only.
    let mut open_tabs = 0;
    for v in w.vaults.keys() {
        open_tabs += q.tab().tabs_of(*v).query().unwrap().len();
    }
    let indexed: usize = PROVIDERS
        .iter()
        .map(|p| q.tab().tabs_of_provider((*p).into()).query().unwrap().len())
        .sum();
    assert_eq!(indexed, open_tabs, "step {n}: provider index out of sync");
    // 1. Solvency.
    let owed = q.admin().total_owed(uzoza_rail_client::admin::Asset::Vara).query().unwrap();
    assert_eq!(
        owed,
        w.ctx.program_balance(),
        "step {n}: insolvent or stranded"
    );
    for v in w.vaults.keys() {
        let info = q
            .vault()
            .vault(*v)
            .query()
            .unwrap()
            .expect("tracked vault exists");
        // 3. No payment left in flight between calls.
        assert_eq!(info.in_flight, 0, "step {n}: vault {v} in flight");
        // 3. Reservations match the open tabs exactly.
        let tabs = q.tab().tabs_of(*v).query().unwrap();
        let unpaid: u128 = tabs.iter().map(|(_, t)| t.limit - t.paid).sum();
        assert_eq!(info.reserved, unpaid, "step {n}: vault {v} reserved");
        for (id, t) in &tabs {
            assert!(
                t.paid <= t.drawn && t.drawn <= t.limit,
                "step {n}: tab {id}"
            );
            assert!(t.drawn - t.paid < ED, "step {n}: tab {id} unpaid >= ED");
        }
        // 3. Each open tab is listed under its provider.
        for (id, t) in &tabs {
            let listed = q.tab().tabs_of_provider(t.provider).query().unwrap();
            assert!(
                listed.iter().any(|(lid, _)| lid == id),
                "step {n}: tab {id} missing from its provider's index"
            );
        }
        // 4. Mandates stay within their caps.
        for agent in q.mandate().agents_of(*v).query().unwrap() {
            let m = q
                .mandate()
                .mandate(*v, agent)
                .query()
                .unwrap()
                .unwrap()
                .mandate;
            assert!(m.spent_in_period <= m.period_cap, "step {n}: period cap");
            assert!(m.spent_total <= m.lifetime_cap, "step {n}: lifetime cap");
        }
    }
}

async fn run(seed: u64, steps: usize) {
    let ctx = Ctx::new().await;
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    let mut w = World {
        ctx,
        program_payee,
        vaults: BTreeMap::new(),
        next_ref: 0,
        ok: BTreeMap::new(),
        errs: BTreeMap::new(),
    };
    let mut rng = Rng(seed);
    for n in 0..steps {
        step(&mut w, &mut rng, n).await;
        check_invariants(&w, n).await;
    }
    eprintln!("seed {seed:#x} successes: {:?}", w.ok);
    eprintln!("seed {seed:#x} errors: {:?}", w.errs);

    // The money paths were really exercised.
    for (op, min) in [
        ("create_vault", 3),
        ("grant", 3),
        ("pay.paid", 5),
        ("open_tab", 3),
        ("draw", 5),
        ("draw.paid_out", 1),
    ] {
        let got = w.ok.get(op).copied().unwrap_or(0);
        assert!(got >= min, "seed {seed:#x}: only {got} successful {op}");
    }
    let bounces = w.ok.get("pay.bounced").copied().unwrap_or(0)
        + w.ok.get("pay_direct.bounced").copied().unwrap_or(0);
    assert!(bounces >= 1, "seed {seed:#x}: no bounce exercised");

    // Wind down: close every tab and vault and claim every credit; all value
    // must come back out.
    let q = w.ctx.as_(STRANGER);
    if q.admin().config().query().unwrap().paused {
        w.ctx.as_(ADMIN).admin().unpause().await.unwrap().unwrap();
    }
    for (v, owner) in w.vaults.clone() {
        for (id, _) in q.tab().tabs_of(v).query().unwrap() {
            w.ctx.as_(owner).tab().close_tab(id).await.unwrap().unwrap();
        }
        let closed = w
            .ctx
            .as_(owner)
            .vault()
            .close_vault(v)
            .with_value(VARA)
            .await
            .unwrap();
        assert!(closed.is_ok(), "seed {seed:#x}: vault {v}: {closed:?}");
        w.vaults.remove(&v);
    }
    for p in PROVIDERS {
        let _ = w.ctx.as_(p).tab().claim_credits().await.unwrap();
    }
    check_invariants(&w, steps).await;
    let owed = q.admin().total_owed(uzoza_rail_client::admin::Asset::Vara).query().unwrap();
    // Only provider credits too small to send (below ED) can remain.
    assert!(
        owed < PROVIDERS.len() as u128 * ED,
        "seed {seed:#x}: {owed} left after wind-down"
    );
    assert_eq!(owed, w.ctx.program_balance());
}

#[tokio::test]
async fn random_sequences_seed_1() {
    run(0x9E37_79B9_7F4A_7C15, 300).await;
}

#[tokio::test]
async fn random_sequences_seed_2() {
    run(0xD1B5_4A32_D192_ED03, 300).await;
}

#[tokio::test]
async fn random_sequences_seed_3() {
    run(0x8CB9_2BA7_2F3D_8DD7, 300).await;
}

#[tokio::test]
async fn random_sequences_seed_4() {
    run(0xA076_1D64_78BD_642F, 300).await;
}

#[tokio::test]
async fn random_sequences_seed_5() {
    run(0xE703_7ED1_A0B4_28DB, 300).await;
}

#[tokio::test]
async fn random_sequences_seed_6() {
    run(0x8EBC_6AF0_9C88_C6E3, 300).await;
}
