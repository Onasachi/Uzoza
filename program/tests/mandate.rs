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
    ctx.terms(&[PAYEE, PAYEE_2])
}

#[tokio::test]
async fn owner_grants_and_queries() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();

    let status = m.mandate(id, AGENT.into()).await.unwrap().unwrap();
    assert_eq!(status.mandate.per_payment_cap, 5 * VARA);
    assert_eq!(status.mandate.lifetime_cap, 1_000 * VARA);
    assert_eq!(status.remaining_in_period, 20 * VARA);
    assert_eq!(status.remaining_lifetime, 1_000 * VARA);
    assert!(!status.expired);
    assert_eq!(status.mandate.payees.len(), 2);

    assert_eq!(m.mandates_of(AGENT.into()).await.unwrap(), vec![id]);
    assert_eq!(m.agents_of(id).await.unwrap(), vec![ActorId::from(AGENT)]);
}

#[tokio::test]
async fn duplicate_payees_are_collapsed() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, VARA).await;
    ctx.grant(id, AGENT, ctx.terms(&[PAYEE, PAYEE, PAYEE_2, PAYEE]))
        .await;
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.mandate.payees.len(), 2);
}

#[tokio::test]
async fn only_owner_grants() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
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
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    ctx.grant(id, AGENT, terms(&ctx)).await;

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
    // Nor can it withdraw or close the vault.
    assert_eq!(
        ctx.as_(AGENT).vault().withdraw(id, VARA).await.unwrap(),
        Err(uzoza_rail_client::vault::RailError::NotVaultOwner)
    );
    assert_eq!(
        ctx.as_(AGENT).vault().close_vault(id).await.unwrap(),
        Err(uzoza_rail_client::vault::RailError::NotVaultOwner)
    );

    let status = agent.mandate(id, AGENT.into()).await.unwrap().unwrap();
    assert_eq!(status.mandate.per_payment_cap, 5 * VARA);
    assert_eq!(status.mandate.payees.len(), 2);
}

#[tokio::test]
async fn invalid_terms_rejected() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();

    let cases: Vec<(&str, Box<dyn Fn(&mut MandateTerms)>)> = vec![
        (
            "per-payment above period",
            Box::new(|t| t.per_payment_cap = 21 * VARA),
        ),
        (
            "per-payment above lifetime",
            Box::new(|t| t.lifetime_cap = 4 * VARA),
        ),
        ("zero per-payment", Box::new(|t| t.per_payment_cap = 0)),
        ("zero period cap", Box::new(|t| t.period_cap = 0)),
        ("zero period length", Box::new(|t| t.period_blocks = 0)),
        ("no payees", Box::new(|t| t.payees.clear())),
        (
            "33 payees",
            Box::new(|t| t.payees = (0..33u64).map(|i| ActorId::from(1_000 + i)).collect()),
        ),
    ];
    for (name, f) in cases {
        let mut t = terms(&ctx);
        f(&mut t);
        assert_eq!(
            m.grant(id, AGENT.into(), t).await.unwrap(),
            Err(RailError::InvalidMandate),
            "{name}"
        );
    }

    let mut t = terms(&ctx);
    t.expires_at = ctx.block();
    assert_eq!(
        m.grant(id, AGENT.into(), t).await.unwrap(),
        Err(RailError::InvalidMandate),
        "expiry not in the future"
    );

    assert_eq!(
        m.grant(id, OWNER.into(), terms(&ctx)).await.unwrap(),
        Err(RailError::OwnerCannotBeAgent)
    );
    assert_eq!(
        m.grant(99, AGENT.into(), terms(&ctx)).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
    assert!(m.agents_of(id).await.unwrap().is_empty());
}

#[tokio::test]
async fn zero_and_rail_cannot_be_agent_or_payee() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut m = ctx.as_(OWNER).mandate();

    for bad in [ActorId::zero(), ctx.program_id] {
        assert_eq!(
            m.grant(id, bad, terms(&ctx)).await.unwrap(),
            Err(RailError::InvalidAgent)
        );
        let mut t = terms(&ctx);
        t.payees.push(bad);
        assert_eq!(
            m.grant(id, AGENT.into(), t).await.unwrap(),
            Err(RailError::InvalidPayee)
        );
    }
}

#[tokio::test]
async fn agents_per_vault_are_capped() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let max = ctx
        .as_(OWNER)
        .admin()
        .config()
        .await
        .unwrap()
        .max_agents_per_vault as u64;
    let mut m = ctx.as_(OWNER).mandate();
    for i in 0..max {
        m.grant(id, ActorId::from(5_000 + i), terms(&ctx))
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        m.grant(id, AGENT.into(), terms(&ctx)).await.unwrap(),
        Err(RailError::TooManyAgents)
    );
    // Replacing an existing agent's mandate is still allowed at the cap.
    let mut t = terms(&ctx);
    t.per_payment_cap = VARA;
    m.grant(id, ActorId::from(5_000), t).await.unwrap().unwrap();
    // Revoking one frees a slot.
    m.revoke(id, ActorId::from(5_001)).await.unwrap().unwrap();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn grant_refuses_attached_value() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, VARA).await;
    let mut m = ctx.as_(OWNER).mandate();
    assert_eq!(
        m.grant(id, AGENT.into(), terms(&ctx))
            .with_value(VARA)
            .await
            .unwrap(),
        Err(RailError::UnexpectedValue)
    );
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        m.revoke(id, AGENT.into()).with_value(VARA).await.unwrap(),
        Err(RailError::UnexpectedValue)
    );
    assert_eq!(ctx.program_balance(), VARA);
}

#[tokio::test]
async fn owner_revokes() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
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
async fn grant_and_revoke_work_while_paused() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    let mut m = ctx.as_(OWNER).mandate();
    m.grant(id, AGENT.into(), terms(&ctx))
        .await
        .unwrap()
        .unwrap();
    m.revoke(id, AGENT.into()).await.unwrap().unwrap();
}

#[tokio::test]
async fn mandate_reports_expiry() {
    let ctx = Ctx::new().await;
    let id = ctx.vault_for(OWNER, 100 * VARA).await;
    let mut t = terms(&ctx);
    t.expires_at = ctx.block() + 3;
    ctx.grant(id, AGENT, t).await;
    ctx.skip_blocks(5);
    let status = ctx
        .as_(OWNER)
        .mandate()
        .mandate(id, AGENT.into())
        .await
        .unwrap()
        .unwrap();
    assert!(status.expired);
}

#[tokio::test]
async fn agent_can_hold_mandates_on_several_vaults() {
    let ctx = Ctx::new().await;
    let a = ctx.vault_for(OWNER, VARA).await;
    let b = ctx.vault_for(OWNER, VARA).await;
    ctx.grant(a, AGENT, terms(&ctx)).await;
    ctx.grant(b, AGENT, terms(&ctx)).await;
    let mut vaults = ctx
        .as_(OWNER)
        .mandate()
        .mandates_of(AGENT.into())
        .await
        .unwrap();
    vaults.sort();
    assert_eq!(vaults, vec![a, b]);
}
