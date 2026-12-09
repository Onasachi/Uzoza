#![allow(dead_code)]

use sails_rs::{
    client::*,
    gtest::{Program, System, constants::EXISTENTIAL_DEPOSIT},
    prelude::*,
};
use uzoza_rail_client::{
    TokenInfo, UzozaRailClient as _, UzozaRailClientCtors as _, UzozaRailClientProgram,
    admin::Admin as _,
    mandate::{Mandate as _, MandateTerms},
    vault::Vault as _,
};

pub const ADMIN: u64 = 100;
pub const OWNER: u64 = 101;
pub const AGENT: u64 = 102;
pub const PAYEE: u64 = 103;
pub const STRANGER: u64 = 104;
pub const PAYEE_2: u64 = 105;
pub const OWNER_2: u64 = 106;
pub const AGENT_2: u64 = 107;
/// A provider account funded for gas, so it can call `draw`.
pub const PROVIDER: u64 = 108;
pub const PROVIDER_2: u64 = 109;

pub const VARA: u128 = 1_000_000_000_000;
pub const ED: u128 = EXISTENTIAL_DEPOSIT;
pub const VAULT_CAP: u128 = 10_000 * VARA;

/// The bridged VFT token program deployed on Vara mainnet as WUSDT and WUSDC
/// (code id 0xe3dd0e57…06fa), fetched from chain storage.
pub const BRIDGED_VFT_WASM: &[u8] = include_bytes!("../fixtures/bridged_vft.wasm");
/// Where tests deploy the token.
pub const TOKEN: u64 = 900;
/// The token's admin and minter (its deployer), like the bridge on mainnet.
pub const TOKEN_ADMIN: u64 = 901;
/// One whole token at 6 decimals, like WUSDT.
pub const USDT: u128 = 1_000_000;
pub const TOKEN_CAP: u128 = 5_000 * USDT;

pub type Rail = Actor<UzozaRailClientProgram, GtestEnv>;

pub struct Ctx {
    pub env: GtestEnv,
    pub code_id: CodeId,
    pub program_id: ActorId,
    /// Program balance right after deploy, before any deposit.
    pub base_balance: u128,
}

impl Ctx {
    pub async fn new() -> Self {
        Self::build(false).await
    }

    /// A rail with the bridged token deployed at `TOKEN` and registered with
    /// a per-vault cap of `TOKEN_CAP`.
    pub async fn with_token() -> Self {
        Self::build(true).await
    }

    async fn build(with_token: bool) -> Self {
        let system = System::new();
        system.init_logger_with_default_filter("gwasm=warn,gtest=warn,sails=warn");
        for who in [
            ADMIN, OWNER, AGENT, STRANGER, OWNER_2, AGENT_2, PROVIDER, PROVIDER_2, TOKEN_ADMIN, PAYEE,
        ] {
            system.mint_to(who, 1_000_000 * VARA);
        }
        let mut tokens = vec![];
        if with_token {
            let token = Program::from_binary_with_id(&system, TOKEN, BRIDGED_VFT_WASM);
            let init = ("New", "Bridged Tether USD", "WUSDT", 6u8).encode();
            let mid = token.send_bytes(TOKEN_ADMIN, init);
            let res = system.run_next_block();
            assert!(res.succeed.contains(&mid), "token init failed");
            // Set the token up as the bridge has on mainnet: roles assigned
            // and room in its sharded balance and allowance maps.
            let admin = ActorId::from(TOKEN_ADMIN);
            let setup: [(&str, &str, Vec<u8>); 6] = [
                ("VftAdmin", "SetMinter", admin.encode()),
                ("VftAdmin", "SetPauser", admin.encode()),
                // Capacities must be of the form 2^n - 1.
                ("VftAdmin", "AppendBalancesShard", 1_023u32.encode()),
                ("VftAdmin", "AppendAllowancesShard", 1_023u32.encode()),
                ("VftExtension", "AllocateNextBalancesShard", vec![]),
                ("VftExtension", "AllocateNextAllowancesShard", vec![]),
            ];
            for (service, method, args) in setup {
                let mut payload = (service, method).encode();
                payload.extend(args);
                let mid = token.send_bytes(TOKEN_ADMIN, payload);
                let res = system.run_next_block();
                let reply = res.log().iter().find(|l| l.reply_to() == Some(mid));
                assert!(
                    res.succeed.contains(&mid) && reply.is_some_and(|r| r.reply_code().is_some_and(|c| c.is_success())),
                    "token setup {method} failed: {:?}",
                    reply.map(|r| String::from_utf8_lossy(r.payload()).into_owned())
                );
            }
            tokens.push(TokenInfo {
                token: TOKEN.into(),
                vault_cap: TOKEN_CAP,
            });
        }
        let code_id = system.submit_code(uzoza_rail::WASM_BINARY);
        let env = GtestEnv::new(system, ADMIN.into());
        let program = env
            .deploy::<UzozaRailClientProgram>(code_id, b"uzoza".to_vec())
            .new(VAULT_CAP, tokens)
            .await
            .expect("deploy");
        let program_id = program.id();
        let base_balance = env.system().balance_of(program_id);
        Self {
            env,
            code_id,
            program_id,
            base_balance,
        }
    }

    /// Deploys another program to act as a payee. Programs cannot run on
    /// the zero gas the rail sends value with, so value sent to it bounces.
    pub async fn deploy_program_payee(&self, salt: &[u8]) -> ActorId {
        self.env
            .deploy::<UzozaRailClientProgram>(self.code_id, salt.to_vec())
            .new(VAULT_CAP, vec![])
            .await
            .expect("deploy payee program")
            .id()
    }

    /// The rail as seen by `who`.
    pub fn as_(&self, who: u64) -> Rail {
        Actor::new(self.env.clone().with_actor_id(who.into()), self.program_id)
    }

    pub fn balance(&self, who: u64) -> u128 {
        self.env.system().balance_of(ActorId::from(who))
    }

    /// The program's balance above what it held at deploy.
    pub fn program_balance(&self) -> u128 {
        self.env.system().balance_of(self.program_id) - self.base_balance
    }

    pub fn block(&self) -> u32 {
        self.env.system().block_height()
    }

    /// Advances the chain by `n` blocks, processing messages.
    pub fn skip_blocks(&self, n: u32) {
        for _ in 0..n {
            self.env.run_next_block();
        }
    }

    /// Advances the chain by `n` blocks quickly. Only use when no message is
    /// waiting to be processed.
    pub fn fast_forward(&self, n: u32) {
        self.env.system().run_scheduled_tasks(n);
    }

    /// Asserts the core invariant: what the program owes equals what it holds.
    pub async fn assert_solvent(&self) {
        let owed = self.as_(STRANGER).admin().total_owed(uzoza_rail_client::admin::Asset::Vara).query().unwrap();
        assert_eq!(
            owed,
            self.program_balance(),
            "total_owed != program balance"
        );
    }

    // --- The bridged token, spoken to in its Sails v1 format ---------------

    /// Sends `(service, method, args)` to the token as `from` and returns the
    /// reply payload after the two echoed names, or the token's error text.
    pub fn vft(&self, from: u64, service: &str, method: &str, args: impl Encode) -> Result<Vec<u8>, String> {
        let system = self.env.system();
        let token = system.get_program(TOKEN).expect("token deployed");
        let mut payload = (service, method).encode();
        args.encode_to(&mut payload);
        let mid = token.send_bytes(from, payload);
        let res = system.run_next_block();
        let reply = res
            .log()
            .iter()
            .find(|l| l.reply_to() == Some(mid))
            .expect("token replied");
        if !reply.reply_code().is_some_and(|c| c.is_success()) {
            return Err(String::from_utf8_lossy(reply.payload()).into_owned());
        }
        let mut input = reply.payload();
        // Calls returning `()` get an automatic, empty reply.
        if input.is_empty() {
            return Ok(vec![]);
        }
        let _ = String::decode(&mut input).unwrap();
        let _ = String::decode(&mut input).unwrap();
        Ok(input.to_vec())
    }

    pub fn mint(&self, to: impl Into<ActorId>, amount: u128) {
        self.vft(TOKEN_ADMIN, "VftAdmin", "Mint", (to.into(), U256::from(amount)))
            .unwrap_or_else(|e| std::panic!("mint: {e}"));
    }

    pub fn approve(&self, owner: u64, amount: u128) {
        let ok = self
            .vft(owner, "Vft", "Approve", (self.program_id, U256::from(amount)))
            .unwrap_or_else(|e| std::panic!("approve: {e}"));
        assert!(bool::decode(&mut &ok[..]).is_ok());
    }

    pub fn token_balance(&self, who: impl Into<ActorId>) -> u128 {
        let reply = self
            .vft(STRANGER, "Vft", "BalanceOf", who.into())
            .unwrap_or_else(|e| std::panic!("balance_of: {e}"));
        U256::decode(&mut &reply[..]).unwrap().as_u128()
    }

    /// Pauses or resumes the token, as the bridge's admin could on mainnet.
    pub fn set_token_paused(&self, paused: bool) {
        let method = if paused { "Pause" } else { "Resume" };
        self.vft(TOKEN_ADMIN, "VftAdmin", method, ()).unwrap_or_else(|e| std::panic!("pause/resume: {e}"));
    }

    /// The token invariant: what the rail owes in the token equals the
    /// token balance the token program records for the rail.
    pub async fn assert_token_solvent(&self) {
        let owed = self
            .as_(STRANGER)
            .admin()
            .total_owed(uzoza_rail_client::admin::Asset::Token(TOKEN.into()))
            .query()
            .unwrap();
        assert_eq!(owed, self.token_balance(self.program_id), "token owed != token held");
    }

    /// Opens a token vault for `owner` holding `amount`: mint, approve, deposit.
    pub async fn token_vault_for(&self, owner: u64, amount: u128) -> u64 {
        let rail = self.as_(owner);
        let id = rail
            .vault()
            .create_token_vault(TOKEN.into())
            .await
            .unwrap()
            .unwrap();
        self.mint(owner, amount);
        self.approve(owner, amount);
        let out = rail.vault().deposit_token(id, amount).await.unwrap().unwrap();
        assert_eq!(out, uzoza_rail_client::vault::TokenMove::Done { balance: amount });
        id
    }

    /// Opens a vault for `owner` holding `amount`.
    pub async fn vault_for(&self, owner: u64, amount: u128) -> u64 {
        self.as_(owner)
            .vault()
            .create_vault()
            .with_value(amount)
            .await
            .unwrap()
            .unwrap()
    }

    /// Grants `agent` a mandate on `vault_id`.
    pub async fn grant(&self, vault_id: u64, agent: u64, terms: MandateTerms) {
        self.as_(OWNER)
            .mandate()
            .grant(vault_id, agent.into(), terms)
            .await
            .unwrap()
            .unwrap();
    }

    /// Mandate terms with generous caps, paying `payees`, valid for 1,000 blocks.
    pub fn terms(&self, payees: &[u64]) -> MandateTerms {
        MandateTerms {
            per_payment_cap: 5 * VARA,
            period_cap: 20 * VARA,
            period_blocks: 100,
            lifetime_cap: 1_000 * VARA,
            expires_at: self.block() + 1_000,
            payees: payees.iter().map(|p| ActorId::from(*p)).collect(),
        }
    }
}

pub fn call_ref(n: u64) -> H256 {
    let mut b = [0u8; 32];
    b[24..].copy_from_slice(&n.to_be_bytes());
    H256::from(b)
}
