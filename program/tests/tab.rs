//! Tab service: open, draw, close, credits, permissions, agent limits,
//! revoke, pause scope, and solvency after every step.

mod common;

use common::*;
use sails_rs::{futures::StreamExt as _, prelude::*};
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    pay::Pay as _,
    tab::{RailError, ReceiptKind, Tab as _, events::TabEvents},
    vault::Vault as _,
};

const TENTH: u128 = VARA / 10;
/// Enough gas to open a tab, too little to also reserve `AUTO_CLOSE_GAS`
/// for the delayed close: such a tab stays open after expiry until someone
/// closes it.
const NO_AUTO_CLOSE_GAS: u64 = 3_000_000_000;

/// A vault with 100 VARA. Returns the context and the vault id.
async fn setup() -> (Ctx, u64) {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    (ctx, id)
}

/// Owner opens a tab for PROVIDER on `vault_id`.
async fn owner_tab(ctx: &Ctx, vault_id: u64, limit: u128, per_draw: u128) -> u64 {
    ctx.as_(OWNER)
        .tab()
        .open_tab(
            vault_id,
            PROVIDER.into(),
            limit,
            per_draw,
            ctx.block() + 100,
        )
        .await
        .unwrap()
        .unwrap()
}

fn agent_terms(ctx: &Ctx) -> MandateTerms {
    MandateTerms {
        per_payment_cap: 2 * VARA,
        period_cap: 20 * VARA,
        period_blocks: 1_000,
        lifetime_cap: 50 * VARA,
        expires_at: ctx.block() + 500,
        payees: vec![PROVIDER.into()],
    }
}

#[tokio::test]
async fn provider_draws_and_is_paid_in_the_reply() {
    let (ctx, id) = setup().await;
    let mut tab = ctx.as_(PROVIDER).tab();
    let mut events = tab.listen().await.unwrap();
    let tab_id = owner_tab(&ctx, id, 10 * VARA, 2 * VARA).await;

    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 90 * VARA);
    assert_eq!(vault.reserved, 10 * VARA);
    ctx.assert_solvent().await;
    let (_, opened) = events.next().await.unwrap();
    assert!(matches!(opened, TabEvents::Opened { tab_id: t, .. } if t == tab_id));

    let before = ctx.balance(PROVIDER);
    for n in 0..3u64 {
        let out = tab
            .draw(tab_id, 2 * VARA, call_ref(n))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.paid_out, 2 * VARA);
        assert_eq!(out.unsettled, 0);
        assert_eq!(out.remaining, 10 * VARA - 2 * VARA * (n as u128 + 1));
        assert_eq!(out.receipt.kind, ReceiptKind::Draw);
        assert_eq!(out.receipt.tab_id, Some(tab_id));
        assert_eq!(out.receipt.vault_id, Some(id));
        assert_eq!(out.receipt.payee, PROVIDER.into());
        let (_, drawn) = events.next().await.unwrap();
        assert_eq!(
            drawn,
            TabEvents::Drawn {
                receipt: out.receipt.clone(),
                paid_out: 2 * VARA
            }
        );
        ctx.assert_solvent().await;
    }
    // The provider got 6 VARA, less the gas of three calls.
    let gained = ctx.balance(PROVIDER) + VARA - before;
    assert!(gained > 5 * VARA && gained <= 7 * VARA, "gained {gained}");
    // Draw receipts are queryable like payments.
    assert!(
        ctx.as_(OWNER)
            .pay()
            .receipt_for(id, call_ref(1))
            .await
            .unwrap()
            .is_some()
    );

    // Owner closes: 4 undrawn VARA return to the vault.
    let settlement = ctx
        .as_(OWNER)
        .tab()
        .close_tab(tab_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settlement.drawn, 6 * VARA);
    assert_eq!(settlement.returned_to_vault, 4 * VARA);
    assert_eq!(settlement.credited_to_provider, 0);
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 94 * VARA);
    assert_eq!(vault.reserved, 0);
    assert!(tab.tab(tab_id).await.unwrap().is_none());
    assert_eq!(ctx.program_balance(), 94 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn sub_ed_draws_accrue_and_pay_out_once_they_reach_ed() {
    let (ctx, id) = setup().await;
    let tab_id = owner_tab(&ctx, id, 5 * VARA, VARA).await;
    let mut tab = ctx.as_(PROVIDER).tab();
    // 0.3 VARA per call: nothing moves until 1.2 VARA has accrued.
    for n in 0..3u64 {
        let out = tab
            .draw(tab_id, 3 * TENTH, call_ref(n))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.paid_out, 0);
        assert_eq!(out.unsettled, 3 * TENTH * (n as u128 + 1));
        ctx.assert_solvent().await;
    }
    let out = tab
        .draw(tab_id, 3 * TENTH, call_ref(3))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.paid_out, 12 * TENTH);
    assert_eq!(out.unsettled, 0);
    let info = tab.tab(tab_id).await.unwrap().unwrap();
    assert_eq!(info.drawn, 12 * TENTH);
    assert_eq!(info.paid, 12 * TENTH);
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.reserved, 5 * VARA - 12 * TENTH);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn unpaid_remainder_becomes_claimable_credits() {
    let (ctx, id) = setup().await;
    let mut tab = ctx.as_(PROVIDER).tab();
    let t1 = owner_tab(&ctx, id, 5 * VARA, VARA).await;
    tab.draw(t1, 4 * TENTH, call_ref(1)).await.unwrap().unwrap();
    tab.draw(t1, 4 * TENTH, call_ref(2)).await.unwrap().unwrap();
    let settlement = ctx.as_(OWNER).tab().close_tab(t1).await.unwrap().unwrap();
    assert_eq!(settlement.credited_to_provider, 8 * TENTH);
    assert_eq!(settlement.returned_to_vault, 5 * VARA - 8 * TENTH);
    assert_eq!(tab.credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).await.unwrap(), 8 * TENTH);
    ctx.assert_solvent().await;

    // 0.8 VARA cannot be sent on its own: it waits for more.
    assert_eq!(
        tab.claim_credits().await.unwrap(),
        Err(RailError::BelowExistentialDeposit)
    );
    assert_eq!(tab.credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).await.unwrap(), 8 * TENTH);

    let t2 = owner_tab(&ctx, id, 5 * VARA, VARA).await;
    tab.draw(t2, 5 * TENTH, call_ref(3)).await.unwrap().unwrap();
    // The provider closes this one itself; 0.5 is still below ED, so it is credited.
    let settlement = tab.close_tab(t2).await.unwrap().unwrap();
    assert_eq!(settlement.paid_to_provider, 0);
    assert_eq!(settlement.credited_to_provider, 5 * TENTH);
    assert_eq!(tab.credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).await.unwrap(), 13 * TENTH);

    let before = ctx.balance(PROVIDER);
    let claimed = tab.claim_credits().await.unwrap().unwrap();
    assert_eq!(claimed, 13 * TENTH);
    assert!(ctx.balance(PROVIDER) + VARA > before + 13 * TENTH);
    assert_eq!(tab.credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).await.unwrap(), 0);
    assert_eq!(
        tab.claim_credits().await.unwrap(),
        Err(RailError::NoCredits)
    );
    // Only the provider can claim its credits; others have none.
    assert_eq!(
        ctx.as_(OWNER).tab().claim_credits().await.unwrap(),
        Err(RailError::NoCredits)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn draw_checks() {
    let (ctx, id) = setup().await;
    let tab_id = owner_tab(&ctx, id, 5 * VARA, 2 * VARA).await;
    let mut tab = ctx.as_(PROVIDER).tab();

    assert_eq!(
        ctx.as_(STRANGER)
            .tab()
            .draw(tab_id, VARA, call_ref(1))
            .await
            .unwrap(),
        Err(RailError::NotTabProvider)
    );
    assert_eq!(
        ctx.as_(OWNER)
            .tab()
            .draw(tab_id, VARA, call_ref(1))
            .await
            .unwrap(),
        Err(RailError::NotTabProvider)
    );
    assert_eq!(
        tab.draw(99, VARA, call_ref(1)).await.unwrap(),
        Err(RailError::TabNotFound)
    );
    assert_eq!(
        tab.draw(tab_id, 0, call_ref(1)).await.unwrap(),
        Err(RailError::ZeroAmount)
    );
    assert_eq!(
        tab.draw(tab_id, 2 * VARA + 1, call_ref(1)).await.unwrap(),
        Err(RailError::PerDrawCapExceeded)
    );
    assert_eq!(
        tab.draw(tab_id, VARA, call_ref(1))
            .with_value(VARA)
            .await
            .unwrap(),
        Err(RailError::UnexpectedValue)
    );
    // Fill the tab: 2 + 2 + 1 = 5.
    tab.draw(tab_id, 2 * VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tab.draw(tab_id, VARA, call_ref(1)).await.unwrap(),
        Err(RailError::DuplicateCallRef)
    );
    tab.draw(tab_id, 2 * VARA, call_ref(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        tab.draw(tab_id, 2 * VARA, call_ref(3)).await.unwrap(),
        Err(RailError::TabLimitExceeded)
    );
    tab.draw(tab_id, VARA, call_ref(3)).await.unwrap().unwrap();
    assert_eq!(
        tab.draw(tab_id, 1, call_ref(4)).await.unwrap(),
        Err(RailError::TabLimitExceeded)
    );
    assert_eq!(ctx.program_balance(), 95 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn draw_refused_after_expiry_and_while_paused() {
    let (ctx, id) = setup().await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 10)
        .with_gas_limit(NO_AUTO_CLOSE_GAS)
        .await
        .unwrap()
        .unwrap();
    let mut tab = ctx.as_(PROVIDER).tab();
    assert!(!tab.tab(tab_id).await.unwrap().unwrap().auto_close);

    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    assert_eq!(
        tab.draw(tab_id, VARA, call_ref(1)).await.unwrap(),
        Err(RailError::Paused)
    );
    ctx.as_(ADMIN).admin().unpause().await.unwrap().unwrap();
    tab.draw(tab_id, VARA, call_ref(1)).await.unwrap().unwrap();

    ctx.skip_blocks(10);
    assert_eq!(
        tab.draw(tab_id, VARA, call_ref(2)).await.unwrap(),
        Err(RailError::TabExpired)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn open_checks() {
    let (ctx, id) = setup().await;
    let mut tab = ctx.as_(OWNER).tab();
    let exp = ctx.block() + 100;
    let p = ActorId::from(PROVIDER);
    for (limit, per_draw, expires) in [
        (0, 0, exp),
        (VARA, 0, exp),
        (VARA, 2 * VARA, exp),
        (VARA, VARA, ctx.block()),
    ] {
        assert_eq!(
            tab.open_tab(id, p, limit, per_draw, expires).await.unwrap(),
            Err(RailError::InvalidTab),
            "{limit} {per_draw} {expires}"
        );
    }
    for bad in [ActorId::zero(), ctx.program_id] {
        assert_eq!(
            tab.open_tab(id, bad, VARA, VARA, exp).await.unwrap(),
            Err(RailError::InvalidPayee)
        );
    }
    assert_eq!(
        tab.open_tab(id, p, 101 * VARA, VARA, exp).await.unwrap(),
        Err(RailError::InsufficientBalance)
    );
    assert_eq!(
        tab.open_tab(99, p, VARA, VARA, exp).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
    assert_eq!(
        tab.open_tab(id, p, VARA, VARA, exp)
            .with_value(VARA)
            .await
            .unwrap(),
        Err(RailError::UnexpectedValue)
    );
    // Someone with no mandate cannot open a tab on the vault.
    assert_eq!(
        ctx.as_(STRANGER)
            .tab()
            .open_tab(id, p, VARA, VARA, exp)
            .await
            .unwrap(),
        Err(RailError::MandateNotFound)
    );
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    assert_eq!(
        tab.open_tab(id, p, VARA, VARA, exp).await.unwrap(),
        Err(RailError::Paused)
    );
    assert_eq!(ctx.program_balance(), 100 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn open_tabs_per_vault_are_capped() {
    let (ctx, id) = setup().await;
    let max = ctx
        .as_(OWNER)
        .admin()
        .config()
        .await
        .unwrap()
        .max_open_tabs_per_vault;
    let mut ids = vec![];
    for _ in 0..max {
        ids.push(owner_tab(&ctx, id, VARA, VARA).await);
    }
    assert_eq!(
        ctx.as_(OWNER)
            .tab()
            .open_tab(id, PROVIDER.into(), VARA, VARA, ctx.block() + 100)
            .await
            .unwrap(),
        Err(RailError::TooManyTabs)
    );
    ctx.as_(OWNER)
        .tab()
        .close_tab(ids[0])
        .await
        .unwrap()
        .unwrap();
    owner_tab(&ctx, id, VARA, VARA).await;
    assert_eq!(
        ctx.as_(OWNER).tab().tabs_of(id).await.unwrap().len(),
        max as usize
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn agent_opens_tabs_only_within_its_mandate() {
    let (ctx, id) = setup().await;
    ctx.grant(id, AGENT, agent_terms(&ctx)).await;
    let mut tab = ctx.as_(AGENT).tab();
    let exp = ctx.block() + 100;

    // Provider must be whitelisted.
    assert_eq!(
        tab.open_tab(id, PROVIDER_2.into(), VARA, VARA, exp)
            .await
            .unwrap(),
        Err(RailError::PayeeNotAllowed)
    );
    // Per-draw cap at most the per-payment cap; no outliving the mandate.
    assert_eq!(
        tab.open_tab(id, PROVIDER.into(), 5 * VARA, 3 * VARA, exp)
            .await
            .unwrap(),
        Err(RailError::InvalidTab)
    );
    assert_eq!(
        tab.open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 501)
            .await
            .unwrap(),
        Err(RailError::InvalidTab)
    );
    // The whole limit counts against the period budget of 20.
    let t1 = tab
        .open_tab(id, PROVIDER.into(), 15 * VARA, 2 * VARA, exp)
        .await
        .unwrap()
        .unwrap();
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, 5 * VARA);
    assert_eq!(
        tab.open_tab(id, PROVIDER.into(), 6 * VARA, VARA, exp)
            .await
            .unwrap(),
        Err(RailError::PeriodBudgetExceeded)
    );
    // Closing returns the undrawn amount to the vault, not to the budget.
    tab.close_tab(t1).await.unwrap().unwrap();
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.remaining_in_period, 5 * VARA);
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn expired_mandate_cannot_open_tabs() {
    let (ctx, id) = setup().await;
    let mut t = agent_terms(&ctx);
    t.expires_at = ctx.block() + 3;
    ctx.grant(id, AGENT, t).await;
    ctx.skip_blocks(3);
    assert_eq!(
        ctx.as_(AGENT)
            .tab()
            .open_tab(id, PROVIDER.into(), VARA, VARA, ctx.block() + 10)
            .await
            .unwrap(),
        Err(RailError::MandateExpired)
    );
}

#[tokio::test]
async fn who_can_close_a_tab() {
    let (ctx, id) = setup().await;
    ctx.grant(id, AGENT, agent_terms(&ctx)).await;
    let exp = ctx.block() + 50;
    let open_by_agent = || async {
        ctx.as_(AGENT)
            .tab()
            .open_tab(id, PROVIDER.into(), VARA, VARA, exp)
            .with_gas_limit(NO_AUTO_CLOSE_GAS)
            .await
            .unwrap()
            .unwrap()
    };

    let t = open_by_agent().await;
    for who in [STRANGER, AGENT_2, ADMIN] {
        assert_eq!(
            ctx.as_(who).tab().close_tab(t).await.unwrap(),
            Err(RailError::TabCloseNotAllowed),
            "caller {who}"
        );
    }
    // The opener, the provider and the owner can each close.
    ctx.as_(AGENT).tab().close_tab(t).await.unwrap().unwrap();
    let t = open_by_agent().await;
    ctx.as_(PROVIDER).tab().close_tab(t).await.unwrap().unwrap();
    let t = open_by_agent().await;
    ctx.as_(OWNER).tab().close_tab(t).await.unwrap().unwrap();
    // After expiry anyone can, which returns the funds to the vault. This is
    // the fallback when no delayed close was scheduled.
    let t = open_by_agent().await;
    ctx.skip_blocks(50);
    ctx.as_(STRANGER).tab().close_tab(t).await.unwrap().unwrap();
    assert_eq!(
        ctx.as_(STRANGER).tab().close_tab(t).await.unwrap(),
        Err(RailError::TabNotFound)
    );
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA);
    assert_eq!(vault.reserved, 0);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn revoke_closes_the_agents_tabs_only() {
    let (ctx, id) = setup().await;
    ctx.grant(id, AGENT, agent_terms(&ctx)).await;
    let exp = ctx.block() + 100;
    let agent_tab = ctx
        .as_(AGENT)
        .tab()
        .open_tab(id, PROVIDER.into(), 4 * VARA, VARA, exp)
        .await
        .unwrap()
        .unwrap();
    let owner_tab_id = owner_tab(&ctx, id, 3 * VARA, VARA).await;
    ctx.as_(PROVIDER)
        .tab()
        .draw(agent_tab, 5 * TENTH, call_ref(1))
        .await
        .unwrap()
        .unwrap();

    ctx.as_(OWNER)
        .mandate()
        .revoke(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    let tabs = ctx.as_(OWNER).tab().tabs_of(id).await.unwrap();
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].0, owner_tab_id);
    // The 0.5 drawn is the provider's; the rest of the agent's tab is back.
    assert_eq!(
        ctx.as_(OWNER)
            .tab()
            .credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara)
            .await
            .unwrap(),
        5 * TENTH
    );
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA - 3 * VARA - 5 * TENTH);
    assert_eq!(vault.reserved, 3 * VARA);
    assert_eq!(
        ctx.as_(PROVIDER)
            .tab()
            .draw(agent_tab, VARA, call_ref(2))
            .await
            .unwrap(),
        Err(RailError::TabNotFound)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn close_and_claim_work_while_paused() {
    let (ctx, id) = setup().await;
    let t1 = owner_tab(&ctx, id, 2 * VARA, VARA).await;
    let t2 = owner_tab(&ctx, id, 2 * VARA, VARA).await;
    let mut tab = ctx.as_(PROVIDER).tab();
    tab.draw(t1, 6 * TENTH, call_ref(1)).await.unwrap().unwrap();
    tab.draw(t2, 6 * TENTH, call_ref(2)).await.unwrap().unwrap();
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    ctx.as_(OWNER).tab().close_tab(t1).await.unwrap().unwrap();
    tab.close_tab(t2).await.unwrap().unwrap();
    assert_eq!(tab.claim_credits().await.unwrap(), Ok(12 * TENTH));
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn vault_with_an_open_tab_cannot_close_or_withdraw_the_reservation() {
    let (ctx, id) = setup().await;
    let t = owner_tab(&ctx, id, 10 * VARA, 10 * VARA).await;
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(
        vault.withdraw(id, 91 * VARA).await.unwrap(),
        Err(uzoza_rail_client::vault::RailError::InsufficientBalance)
    );
    // Even fully drawn and paid out, the tab must be closed first.
    ctx.as_(PROVIDER)
        .tab()
        .draw(t, 10 * VARA, call_ref(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(vault.vault(id).await.unwrap().unwrap().reserved, 0);
    assert_eq!(
        vault.close_vault(id).await.unwrap(),
        Err(uzoza_rail_client::vault::RailError::VaultNotEmpty)
    );
    ctx.as_(OWNER).tab().close_tab(t).await.unwrap().unwrap();
    assert_eq!(vault.close_vault(id).await.unwrap(), Ok(90 * VARA));
    ctx.assert_solvent().await;
}

/// A dishonest provider can take at most the tab, and nothing once the
/// payer closes it.
#[tokio::test]
async fn dishonest_provider_takes_at_most_the_tab() {
    let (ctx, id) = setup().await;
    let t = owner_tab(&ctx, id, 3 * VARA, VARA).await;
    let mut tab = ctx.as_(PROVIDER).tab();
    let mut taken = 0;
    for n in 0..10u64 {
        if let Ok(out) = tab.draw(t, VARA, call_ref(n)).await.unwrap() {
            taken += out.paid_out;
        }
    }
    assert_eq!(taken, 3 * VARA);
    ctx.as_(OWNER).tab().close_tab(t).await.unwrap().unwrap();
    assert_eq!(
        tab.draw(t, VARA, call_ref(99)).await.unwrap(),
        Err(RailError::TabNotFound)
    );
    assert_eq!(ctx.program_balance(), 97 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn tab_draws_and_payments_share_the_vault_replay_guard() {
    let (ctx, id) = setup().await;
    let mut t = agent_terms(&ctx);
    t.payees.push(PAYEE.into());
    ctx.grant(id, AGENT, t).await;
    ctx.as_(AGENT)
        .pay()
        .pay(id, PAYEE.into(), VARA, call_ref(5))
        .await
        .unwrap()
        .unwrap();
    let tab_id = owner_tab(&ctx, id, 2 * VARA, VARA).await;
    assert_eq!(
        ctx.as_(PROVIDER)
            .tab()
            .draw(tab_id, VARA, call_ref(5))
            .await
            .unwrap(),
        Err(RailError::DuplicateCallRef)
    );
}

// --- Expired tabs close themselves through a delayed message ---

#[tokio::test]
async fn expired_tab_closes_itself() {
    let (ctx, id) = setup().await;
    let mut tab = ctx.as_(PROVIDER).tab();
    let mut events = ctx.as_(STRANGER).tab().listen().await.unwrap();
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 10)
        .await
        .unwrap()
        .unwrap();
    assert!(tab.tab(tab_id).await.unwrap().unwrap().auto_close);
    tab.draw(tab_id, 4 * TENTH, call_ref(1))
        .await
        .unwrap()
        .unwrap();

    ctx.skip_blocks(12);
    // Nobody called close_tab: the delayed message did.
    assert!(tab.tab(tab_id).await.unwrap().is_none());
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA - 4 * TENTH);
    assert_eq!(vault.reserved, 0);
    assert_eq!(tab.credits_of(PROVIDER.into(), uzoza_rail_client::tab::Asset::Vara).await.unwrap(), 4 * TENTH);
    // Opened, Drawn, then Closed by the rail itself.
    let mut closed = None;
    for _ in 0..3 {
        if let (_, TabEvents::Closed(s)) = events.next().await.unwrap() {
            closed = Some(s);
        }
    }
    let closed = closed.expect("a Closed event");
    assert_eq!(closed.tab_id, tab_id);
    assert_eq!(closed.returned_to_vault, 5 * VARA - 4 * TENTH);
    assert_eq!(closed.credited_to_provider, 4 * TENTH);
    // The vault can now be closed, with nothing left behind.
    assert_eq!(
        ctx.as_(OWNER).vault().close_vault(id).await.unwrap(),
        Ok(100 * VARA - 4 * TENTH)
    );
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn delayed_close_after_a_manual_close_is_harmless() {
    let (ctx, id) = setup().await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 10)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(OWNER)
        .tab()
        .close_tab(tab_id)
        .await
        .unwrap()
        .unwrap();
    // A new tab gets a new id, so the old delayed close cannot touch it.
    let next = owner_tab(&ctx, id, 3 * VARA, VARA).await;
    assert_ne!(next, tab_id);
    ctx.skip_blocks(12);
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 97 * VARA);
    assert_eq!(vault.reserved, 3 * VARA);
    assert!(ctx.as_(OWNER).tab().tab(next).await.unwrap().is_some());
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn opener_without_gas_for_auto_close_still_gets_a_tab() {
    let (ctx, id) = setup().await;
    let tab_id = ctx
        .as_(OWNER)
        .tab()
        .open_tab(id, PROVIDER.into(), 5 * VARA, VARA, ctx.block() + 10)
        .with_gas_limit(NO_AUTO_CLOSE_GAS)
        .await
        .unwrap()
        .unwrap();
    let mut tab = ctx.as_(STRANGER).tab();
    assert!(!tab.tab(tab_id).await.unwrap().unwrap().auto_close);
    ctx.skip_blocks(12);
    // Still open after expiry, and anyone can close it.
    assert!(tab.tab(tab_id).await.unwrap().is_some());
    tab.close_tab(tab_id).await.unwrap().unwrap();
    let vault = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(vault.balance, 100 * VARA);
    ctx.assert_solvent().await;
}

#[tokio::test]
async fn providers_can_list_their_tabs_across_vaults() {
    let ctx = Ctx::new().await;
    let a = ctx.vault_for(OWNER, 50 * VARA).await;
    let b = ctx.vault_for(OWNER_2, 50 * VARA).await;
    let open = |who: u64, vault: u64, provider: u64| {
        let ctx = &ctx;
        async move {
            ctx.as_(who)
                .tab()
                .open_tab(vault, provider.into(), VARA, VARA, ctx.block() + 100)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let t1 = open(OWNER, a, PROVIDER).await;
    let t2 = open(OWNER_2, b, PROVIDER).await;
    let t3 = open(OWNER, a, PROVIDER_2).await;
    let q = ctx.as_(STRANGER).tab();
    let ids = |v: Vec<(u64, uzoza_rail_client::tab::TabInfo)>| {
        v.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
    };
    assert_eq!(
        ids(q.tabs_of_provider(PROVIDER.into()).await.unwrap()),
        vec![t1, t2]
    );
    assert_eq!(
        ids(q.tabs_of_provider(PROVIDER_2.into()).await.unwrap()),
        vec![t3]
    );
    assert!(
        q.tabs_of_provider(STRANGER.into())
            .await
            .unwrap()
            .is_empty()
    );
    // Closed tabs drop out of the index.
    ctx.as_(OWNER).tab().close_tab(t1).await.unwrap().unwrap();
    assert_eq!(
        ids(q.tabs_of_provider(PROVIDER.into()).await.unwrap()),
        vec![t2]
    );
}
