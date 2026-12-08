//! Vault and Admin services, including self-custody rules 1 (only the owner
//! withdraws, even while paused) and 2 (no admin path to funds).

mod common;

use common::*;
use uzoza_rail_client::{
    UzozaRailClient as _,
    admin::{Admin as _, RailError as AdminError},
    vault::{RailError, Vault as _},
};

#[tokio::test]
async fn create_deposit_withdraw_round_trip() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();

    let id = vault
        .create_vault()
        .with_value(100 * VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(id, 1);

    let bal = vault
        .deposit(id)
        .with_value(50 * VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bal, 150 * VARA);
    assert_eq!(ctx.program_balance(), 150 * VARA);

    let info = vault.vault(id).await.unwrap().unwrap();
    assert_eq!(info.owner, OWNER.into());
    assert_eq!(info.balance, 150 * VARA);

    let before = ctx.balance(OWNER);
    let left = vault.withdraw(id, 40 * VARA).await.unwrap().unwrap();
    assert_eq!(left, 110 * VARA);
    assert_eq!(ctx.program_balance(), 110 * VARA);
    // The owner received 40 VARA, minus gas paid for the call.
    let gained = ctx.balance(OWNER) + VARA - before;
    assert!(gained > 39 * VARA && gained <= 41 * VARA, "gained {gained}");

    let all = vault.vaults_of(OWNER.into()).await.unwrap();
    assert_eq!(all.len(), 1);
}

#[tokio::test]
async fn only_owner_withdraws() {
    let ctx = Ctx::new().await;
    let id = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .with_value(100 * VARA)
        .await
        .unwrap()
        .unwrap();

    for who in [STRANGER, AGENT, ADMIN] {
        let res = ctx.as_(who).vault().withdraw(id, 10 * VARA).await.unwrap();
        assert_eq!(res, Err(RailError::NotVaultOwner), "caller {who}");
    }
    assert_eq!(ctx.program_balance(), 100 * VARA);
}

#[tokio::test]
async fn only_owner_deposits() {
    let ctx = Ctx::new().await;
    let id = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .await
        .unwrap()
        .unwrap();
    let res = ctx
        .as_(STRANGER)
        .vault()
        .deposit(id)
        .with_value(10 * VARA)
        .await
        .unwrap();
    assert_eq!(res, Err(RailError::NotVaultOwner));
    // The rejected deposit's value went back to the sender.
    assert_eq!(ctx.program_balance(), 0);
}

#[tokio::test]
async fn withdraw_rejects_overdraw_zero_and_dust() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = vault
        .create_vault()
        .with_value(10 * VARA)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        vault.withdraw(id, 11 * VARA).await.unwrap(),
        Err(RailError::InsufficientBalance)
    );
    assert_eq!(
        vault.withdraw(id, 0).await.unwrap(),
        Err(RailError::ZeroAmount)
    );
    if ED > 1 {
        assert_eq!(
            vault.withdraw(id, ED - 1).await.unwrap(),
            Err(RailError::BelowExistentialDeposit)
        );
    }
    assert_eq!(
        vault.withdraw(99, VARA).await.unwrap(),
        Err(RailError::VaultNotFound)
    );
    assert_eq!(ctx.program_balance(), 10 * VARA);
}

#[tokio::test]
async fn deposit_cap_is_enforced() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    assert_eq!(
        vault
            .create_vault()
            .with_value(VAULT_CAP + VARA)
            .await
            .unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    let id = vault
        .create_vault()
        .with_value(VAULT_CAP - VARA)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        vault.deposit(id).with_value(2 * VARA).await.unwrap(),
        Err(RailError::VaultCapExceeded)
    );
    vault.deposit(id).with_value(VARA).await.unwrap().unwrap();
    assert_eq!(ctx.program_balance(), VAULT_CAP);
}

#[tokio::test]
async fn deposit_without_value_rejected() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = vault.create_vault().await.unwrap().unwrap();
    assert_eq!(vault.deposit(id).await.unwrap(), Err(RailError::ZeroAmount));
}

// --- Self-custody rule 1: withdraw works while paused ---

#[tokio::test]
async fn withdraw_works_while_paused() {
    let ctx = Ctx::new().await;
    let mut vault = ctx.as_(OWNER).vault();
    let id = vault
        .create_vault()
        .with_value(100 * VARA)
        .await
        .unwrap()
        .unwrap();

    ctx.as_(ADMIN).admin().pause().await.unwrap().unwrap();
    assert!(ctx.as_(OWNER).admin().config().await.unwrap().paused);

    // New deposits are refused while paused...
    assert_eq!(
        vault.deposit(id).with_value(VARA).await.unwrap(),
        Err(RailError::Paused)
    );
    assert_eq!(
        vault.create_vault().with_value(VARA).await.unwrap(),
        Err(RailError::Paused)
    );
    // ...but the owner can always take their money out.
    let left = vault.withdraw(id, 100 * VARA).await.unwrap().unwrap();
    assert_eq!(left, 0);
    assert_eq!(ctx.program_balance(), 0);
}

// --- Self-custody rule 2: no admin path to funds ---

#[tokio::test]
async fn admin_cannot_move_funds() {
    let ctx = Ctx::new().await;
    let id = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .with_value(100 * VARA)
        .await
        .unwrap()
        .unwrap();

    let mut admin_vault = ctx.as_(ADMIN).vault();
    assert_eq!(
        admin_vault.withdraw(id, VARA).await.unwrap(),
        Err(RailError::NotVaultOwner)
    );

    // Every admin call leaves every balance untouched.
    let mut admin = ctx.as_(ADMIN).admin();
    admin.pause().await.unwrap().unwrap();
    admin.unpause().await.unwrap().unwrap();
    admin.renounce().await.unwrap().unwrap();
    assert_eq!(ctx.program_balance(), 100 * VARA);
    let info = ctx.as_(OWNER).vault().vault(id).await.unwrap().unwrap();
    assert_eq!(info.balance, 100 * VARA);
}

#[tokio::test]
async fn only_admin_pauses() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(STRANGER).admin();
    assert_eq!(admin.pause().await.unwrap(), Err(AdminError::NotAdmin));
    assert_eq!(admin.unpause().await.unwrap(), Err(AdminError::NotAdmin));
    assert_eq!(admin.renounce().await.unwrap(), Err(AdminError::NotAdmin));
}

#[tokio::test]
async fn renounce_is_permanent_and_unpauses() {
    let ctx = Ctx::new().await;
    let mut admin = ctx.as_(ADMIN).admin();
    admin.pause().await.unwrap().unwrap();
    admin.renounce().await.unwrap().unwrap();

    let cfg = admin.config().await.unwrap();
    assert_eq!(cfg.admin, None);
    assert!(!cfg.paused);
    assert_eq!(admin.pause().await.unwrap(), Err(AdminError::NotAdmin));
}

#[tokio::test]
async fn total_owed_tracks_program_balance() {
    let ctx = Ctx::new().await;
    let id1 = ctx
        .as_(OWNER)
        .vault()
        .create_vault()
        .with_value(30 * VARA)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(OWNER_2)
        .vault()
        .create_vault()
        .with_value(20 * VARA)
        .await
        .unwrap()
        .unwrap();
    ctx.as_(OWNER)
        .vault()
        .withdraw(id1, 5 * VARA)
        .await
        .unwrap()
        .unwrap();

    let owed = ctx.as_(ADMIN).admin().total_owed().await.unwrap();
    assert_eq!(owed, 45 * VARA);
    assert_eq!(owed, ctx.program_balance());
}
