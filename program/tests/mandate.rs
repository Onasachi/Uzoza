//! Mandate service, including self-custody rule 4: the agent key is a
//! session key and cannot edit its own mandate or add payees.

mod common;

use common::*;
use sails_rs::prelude::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms, RailError},
    vault::Vault as _,
};

fn terms(ctx: &Ctx) -> MandateTerms {
    MandateTerms {
        per_payment_cap: 5 * VARA,
        period_cap: 20 * VARA,
        period_blocks: 100,
        expires_at: ctx.block() + 1_000,
        payees: vec![PAYEE.into(), PAYEE_2.into()],
    }
}

async fn vault_with(ctx: &Ctx, amount: u128) -> u64 {
    ctx.as_(OWNER)
        .vault()
        .create_vault()
        .with_value(amount)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn owner_grants_and_queries() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();

    let status = m.mandate(id, AGENT.into()).await.unwrap().unwrap();
    assert_eq!(status.mandate.per_payment_cap, 5 * VARA);
    assert_eq!(status.remaining_in_period, 20 * VARA);
    assert!(!status.expired);
    // Payees are stored sorted and deduplicated.
    assert_eq!(status.mandate.payees.len(), 2);

    assert_eq!(m.mandates_of(AGENT.into()).await.unwrap(), vec![id]);
    assert_eq!(m.agents_of(id).await.unwrap(), vec![ActorId::from(AGENT)]);
}

#[tokio::test]
async fn only_owner_grants() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    for who in [STRANGER, ADMIN] {
        let res = ctx
            .as_(who)
            .mandate()
            .grant(id, AGENT.into(), terms(&ctx))
            .await
            .unwrap();
        assert_eq!(res, Err(RailError::NotVaultOwner), "caller {who}");
    }
}

#[tokio::test]
async fn agent_cannot_edit_own_mandate() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    ctx.as_(OWNER)
        .mandate()
        .grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();

    // Raise its own caps and add itself as payee: refused.
    let mut greedy = terms(&ctx);
    greedy.per_payment_cap = 20 * VARA;
    greedy.payees.push(AGENT.into());
    let mut agent = ctx.as_(AGENT).mandate();
    assert_eq!(
        agent.grant(id, AGENT.into(), greedy).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );
    assert_eq!(
        agent.revoke(id, AGENT.into()).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );
    // Nor can it withdraw.
    assert_eq!(
        ctx.as_(AGENT).vault().withdraw(id, VARA).await.unwrap(),
        Err(uzoza_rail_client::vault::RailError::NotVaultOwner)
    );

    let status = agent.mandate(id, AGENT.into()).await.unwrap().unwrap();
    assert_eq!(status.mandate.per_payment_cap, 5 * VARA);
    assert_eq!(status.mandate.payees.len(), 2);
}

#[tokio::test]
async fn invalid_terms_rejected() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();

    let mut t = terms(&ctx);
    t.per_payment_cap = 21 * VARA;
    assert_eq!(
        m.grant(id, AGENT.into(), t).await.unwrap(),
        Err(RailError::InvalidMandate)
    );

    let mut t = terms(&ctx);
    t.expires_at = ctx.block();
    assert_eq!(
        m.grant(id, AGENT.into(), t).await.unwrap(),
        Err(RailError::InvalidMandate)
    );

    let mut t = terms(&ctx);
    t.payees = (0..33u64).map(|i| ActorId::from(1_000 + i)).collect();
    assert_eq!(
        m.grant(id, AGENT.into(), t).await.unwrap(),
        Err(RailError::InvalidMandate)
    );

    let mut t = terms(&ctx);
    t.payees.clear();
    assert_eq!(
        m.grant(id, AGENT.into(), t).await.unwrap(),
        Err(RailError::InvalidMandate)
    );

    assert_eq!(
        m.grant(id, OWNER.into(), terms(&ctx)).await.unwrap(),
        Err(RailError::OwnerCannotBeAgent)
    );
    assert_eq!(
        m.grant(99, AGENT.into(), terms(&ctx)).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
}

#[tokio::test]
async fn owner_revokes() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();
    m.revoke(id, AGENT.into()).await.unwrap().unwrap();
    assert!(m.mandate(id, AGENT.into()).await.unwrap().is_none());
    assert_eq!(
        m.revoke(id, AGENT.into()).await.unwrap(),
        Err(RailError::MandateNotFound)
    );
}

#[tokio::test]
async fn revoke_works_while_paused() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    m.revoke(id, AGENT.into()).await.unwrap().unwrap();
}

#[tokio::test]
async fn mandate_reports_expiry() {
    let ctx = Ctx::new().await;
    let id = vault_with(&ctx, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    let mut t = terms(&ctx);
    t.expires_at = ctx.block() + 3;
    m.grant(id, AGENT.into(), t).await.unwrap().unwrap();
    ctx.skip_blocks(5);
    let status = m.mandate(id, AGENT.into()).await.unwrap().unwrap();
    assert!(status.expired);
}
