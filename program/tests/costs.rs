//! What each operation costs its caller, in VARA, measured in gtest (which
//! prices gas like mainnet: 100 value units per gas unit). Run with:
//!
//!     cargo test --release --test costs -- --ignored --nocapture
//!
//! "Net" is what the caller is down after the call, with any value it sent
//! or received taken out. "Held" is gas reserved for later work (the reply
//! of a payment, a tab's delayed close) that is returned once that work runs.

mod common;

use common::*;
use sails_rs::prelude::*;
use uzoza_rail_client::{
    UzozaRailClient as _, admin::Admin as _, mandate::Mandate as _, pay::Pay as _, tab::Tab as _,
    vault::Vault as _,
};

fn vara(raw: i128) -> String {
    let sign = if raw < 0 { "-" } else { "" };
    let r = raw.unsigned_abs();
    format!("{sign}{}.{:06}", r / VARA, (r % VARA) / 1_000_000)
}

struct Meter<'a> {
    ctx: &'a Ctx,
    rows: Vec<(String, String, String)>,
}

impl Meter<'_> {
    /// Records the cost of whatever `f` does for `who`, given the value that
    /// `who` sent (+) or received (-) as part of the operation itself.
    async fn measure<F: core::future::Future<Output = ()>>(
        &mut self,
        name: &str,
        who: u64,
        value_out: i128,
        f: F,
    ) {
        let before = self.ctx.balance(who) as i128;
        f.await;
        let after = self.ctx.balance(who) as i128;
        let net = before - after - value_out;
        self.rows.push((name.to_string(), vara(net), String::new()));
    }
}

#[tokio::test]
#[ignore]
async fn cost_of_each_operation() {
    let ctx = Ctx::new().await;
    let mut m = Meter {
        ctx: &ctx,
        rows: vec![],
    };

    let mut id = 0;
    m.measure(
        "Vault/CreateVault (100 VARA)",
        OWNER,
        100 * VARA as i128,
        async {
            id = ctx.vault_for(OWNER, 100 * VARA).await;
        },
    )
    .await;
    m.measure("Vault/Deposit (10 VARA)", OWNER, 10 * VARA as i128, async {
        ctx.as_(OWNER)
            .vault()
            .deposit(id)
            .with_value(10 * VARA)
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    let mut terms = ctx.terms(&[PAYEE, PROVIDER]);
    m.measure("Mandate/Grant", OWNER, 0, async {
        ctx.grant(id, AGENT, terms.clone()).await;
    })
    .await;
    m.measure("Pay/Pay (1 VARA to an account)", AGENT, 0, async {
        ctx.as_(AGENT)
            .pay()
            .pay(id, PAYEE.into(), VARA, call_ref(1))
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure("Pay/Pay (second payment)", AGENT, 0, async {
        ctx.as_(AGENT)
            .pay()
            .pay(id, PAYEE.into(), VARA, call_ref(2))
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    terms.payees.push(program_payee);
    ctx.grant(id, AGENT, terms).await;
    m.measure("Pay/Pay (bounced by a program)", AGENT, 0, async {
        ctx.as_(AGENT)
            .pay()
            .pay(id, program_payee, VARA, call_ref(3))
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure("Pay/PayDirect (1 VARA)", STRANGER, VARA as i128, async {
        ctx.as_(STRANGER)
            .pay()
            .pay_direct(PAYEE.into(), call_ref(4))
            .with_value(VARA)
            .await
            .unwrap()
            .unwrap();
    })
    .await;

    let mut tab_id = 0;
    let expires = ctx.block() + 50;
    let before_tab = ctx.balance(OWNER) as i128;
    m.measure("Tab/OpenTab (with auto-close)", OWNER, 0, async {
        tab_id = ctx
            .as_(OWNER)
            .tab()
            .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, expires)
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure("Tab/Draw (0.3 VARA, accrues)", PROVIDER, 0, async {
        ctx.as_(PROVIDER)
            .tab()
            .draw(tab_id, 3 * VARA / 10, call_ref(5))
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure(
        "Tab/Draw (1 VARA, pays out 1.3)",
        PROVIDER,
        -(13 * VARA as i128 / 10),
        async {
            ctx.as_(PROVIDER)
                .tab()
                .draw(tab_id, VARA, call_ref(6))
                .await
                .unwrap()
                .unwrap();
        },
    )
    .await;
    ctx.skip_blocks(55);
    let after_auto_close = ctx.balance(OWNER) as i128;
    m.rows.push((
        "Tab/OpenTab + its auto-close, after it ran".into(),
        vara(before_tab - after_auto_close),
        "opener's total once the delayed close returned its unused gas".into(),
    ));

    let mut t2 = 0;
    m.measure("Tab/OpenTab (no auto-close)", OWNER, 0, async {
        t2 = ctx
            .as_(OWNER)
            .tab()
            .open_tab(id, PROVIDER.into(), VARA, VARA, ctx.block() + 50)
            .with_gas_limit(3_000_000_000)
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure("Tab/CloseTab", OWNER, 0, async {
        ctx.as_(OWNER).tab().close_tab(t2).await.unwrap().unwrap();
    })
    .await;
    m.measure("Mandate/Revoke", OWNER, 0, async {
        ctx.as_(OWNER)
            .mandate()
            .revoke(id, AGENT.into())
            .await
            .unwrap()
            .unwrap();
    })
    .await;
    m.measure(
        "Vault/Withdraw (10 VARA)",
        OWNER,
        -(10 * VARA as i128),
        async {
            ctx.as_(OWNER)
                .vault()
                .withdraw(id, 10 * VARA)
                .await
                .unwrap()
                .unwrap();
        },
    )
    .await;

    println!("\n{:<46} {:>12}", "Operation", "Net VARA");
    for (name, net, note) in &m.rows {
        println!("{name:<46} {net:>12}  {note}");
    }
    let _ = ActorId::zero();
}

/// Gas burned by each dispatch of one payment and one delayed tab close,
/// to size REPLY_DEPOSIT and AUTO_CLOSE_GAS. Run with --ignored --nocapture.
#[tokio::test]
#[ignore]
async fn gas_per_dispatch() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let program_payee = ctx.deploy_program_payee(b"payee").await;
    let mut t = ctx.terms(&[PAYEE]);
    t.payees.push(program_payee);
    ctx.grant(id, AGENT, t).await;

    for (label, payee) in [
        ("pay to account", ActorId::from(PAYEE)),
        ("pay bounced", program_payee),
    ] {
        let mut call = ctx
            .as_(AGENT)
            .pay()
            .pay(id, payee, VARA, call_ref(label.len() as u64));
        let mid = call.send_one_way().unwrap();
        println!("\n{label}: message {mid:?}");
        for b in 0..4 {
            let res = ctx.env.system().run_next_block();
            for (m, gas) in &res.gas_burned {
                let who = if *m == mid {
                    "pay (agent's message)"
                } else {
                    "other dispatch"
                };
                println!(
                    "  block +{b}: {who:<24} {gas:>14} gas = {} VARA",
                    vara(*gas as i128 * 100)
                );
            }
        }
    }

    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 3)
        .await
        .unwrap()
        .unwrap();
    println!("\nauto-close of tab {tab_id}:");
    for b in 0..6 {
        let res = ctx.env.system().run_next_block();
        for (_, gas) in &res.gas_burned {
            println!(
                "  block +{b}: delayed close   {gas:>14} gas = {} VARA",
                vara(*gas as i128 * 100)
            );
        }
    }
}

/// Baseline: a call rejected at the first check, so almost all of its cost
/// is loading the program, not our logic.
#[tokio::test]
#[ignore]
async fn baseline_cost() {
    let ctx = Ctx::new().await;
    let before = ctx.balance(STRANGER) as i128;
    let r = ctx.as_(STRANGER).admin().pause().await.unwrap();
    assert!(r.is_err());
    let cost = before - ctx.balance(STRANGER) as i128;
    println!(
        "\nrejected call (Admin/Pause by a stranger): {} VARA",
        vara(cost)
    );
    let before = ctx.balance(STRANGER) as i128;
    let r = ctx.as_(STRANGER).vault().withdraw(1, VARA).await.unwrap();
    assert!(r.is_err());
    let cost = before - ctx.balance(STRANGER) as i128;
    println!(
        "rejected call (Vault/Withdraw, no such vault): {} VARA",
        vara(cost)
    );
}

/// Does the delayed auto-close survive long tabs, and what does waiting cost?
#[tokio::test]
#[ignore]
async fn auto_close_over_long_tabs() {
    for blocks in [50u32, 500, 2_000, 10_000] {
        let ctx = Ctx::new().await;
        let id = ctx.vault_for(OWNER, 100 * VARA).await;
        let before = ctx.balance(OWNER) as i128;
        let tab_id = ctx
            .as_(OWNER)
            .tab()
            .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + blocks)
            .await
            .unwrap()
            .unwrap();
        // Let the chain reach expiry, then process the delayed close.
        ctx.fast_forward(blocks);
        ctx.skip_blocks(3);
        let closed = ctx
            .as_(STRANGER)
            .tab()
            .tab(tab_id)
            .query()
            .unwrap()
            .is_none();
        let cost = before - ctx.balance(OWNER) as i128;
        println!(
            "tab of {blocks:>6} blocks: auto-closed = {closed:<5} opener paid {} VARA",
            vara(cost)
        );
    }
}
