# uzoza-sdk

TypeScript SDK for **UZOZA**, a self-custodial payment rail that lets one AI
agent pay another per call on Vara.

- **Self-custodial.** The user's own wallet creates and funds the vault and
  signs every owner call. Your app gets an agent key that can only spend
  within the limits the user sets, and the user can revoke it at any time.
- **Errors before fees.** Every transaction is dry-run first. If the rail
  would refuse it, you get a typed `UzozaError` (such as
  `InsufficientBalance`) and nothing is signed or paid.
- **Exact amounts.** Every amount is a `bigint` in the smallest unit.

```bash
npm install uzoza-sdk @gear-js/api @polkadot/api
```

## Quick start

```ts
import { Uzoza, parseVara, callRef } from 'uzoza-sdk';

const rail = await Uzoza.connect({ programId: '0x…' }); // mainnet by default
```

### 1. The user creates a vault (their wallet signs)

In the browser, pass the user's address and their wallet's signer. The key
never reaches your app.

```ts
import { web3Enable, web3FromAddress } from '@polkadot/extension-dapp';

await web3Enable('My agent app');
const { signer } = await web3FromAddress(userAddress);
const user = { address: userAddress, signer };

const { result: vaultId } = await rail.createVault(user, parseVara('20'));
```

### 2. The user gives your agent a mandate

```ts
const now = await rail.blockNumber(); // a block is about 3 seconds
await rail.grant(user, vaultId, agentAddress, {
  perPaymentCap: parseVara('1'),
  periodCap: parseVara('5'),
  periodBlocks: 28_800, // about a day
  lifetimeCap: parseVara('20'),
  expiresAt: now + 7 * 28_800, // about a week
  payees: [searchApiAddress, translatorAddress],
});
```

### 3. Your agent pays per call

```ts
const agent = keyring.addFromUri(process.env.AGENT_SEED!); // a session key

const ref = callRef(requestId); // the same request can never be paid twice
const { result } = await rail.pay(agent, {
  vaultId,
  payee: searchApiAddress,
  amount: parseVara('0.5'),
  callRef: ref,
});
if (result.status === 'paid') console.log('receipt', result.receipt.id);
```

### 4. The provider checks the receipt before serving

```ts
const receipt = await rail.verifyPayment({
  vaultId,
  callRef: ref,
  payee: myAddress,
  minAmount: parseVara('0.5'),
});
if (!receipt) return res.status(402).send('Payment required');
```

### Prices under 1 VARA: tabs

Vara refuses transfers below 1 VARA, and each `pay` costs about 0.3 VARA in
gas. For small prices, open a tab once and let the provider draw per call:

```ts
const { result: tabId } = await rail.openTab(agent, {
  vaultId,
  provider: providerAddress,
  limit: parseVara('5'),
  perDrawCap: parseVara('0.01'),
  expiresAt: now + 28_800,
});

// Provider, per call (or per batch of calls):
await rail.draw(provider, { tabId, amount: parseVara('0.01'), callRef: callRef(requestId) });

// Either side, when done. The undrawn part goes back to the vault.
await rail.closeTab(agent, tabId);
```

The provider is paid in the reply once 1 VARA is due; anything smaller left
when the tab closes becomes credits it collects with `claimCredits`.

### The user stays in control

```ts
await rail.revoke(user, vaultId, agentAddress); // stops the agent at once
await rail.withdraw(user, vaultId, parseVara('10')); // never blocked, even when paused
await rail.closeVault(user, vaultId); // returns everything
```

## Built for production

| Situation | What the SDK does |
| --- | --- |
| A malformed argument | Throws `InvalidInput` before any network call |
| The rail would refuse the call | Dry-runs it first and throws the rail's error, with nothing signed and no fee paid |
| An agent fires many payments at once | Sends one signer's transactions one at a time, so they never clash on the nonce; different signers run in parallel |
| The agent crashes and retries a payment | `payOnce` returns the existing receipt for that `callRef` instead of paying twice |
| The user cancels in their wallet | Throws `Rejected` |
| No VARA (or voucher balance) for fees | Throws `TxFailed` |
| A reply never arrives | Throws `Timeout` after `timeoutMs` (default 2 minutes) with the message id, instead of hanging |
| A wrong program id | `Uzoza.connect` checks the program exists and answers as a UZOZA rail |
| A provider needs final settlement | `{ waitFor: 'finalized' }` waits for the block to be final |

### Safe retries

```ts
const { outcome, replayed } = await rail.payOnce(agent, { vaultId, payee, amount, callRef: callRef(requestId) });
// replayed === true: this request was already paid; nothing new was sent.
```

### Live receipts for providers

```ts
const stop = await rail.onReceipt((receipt) => markPaid(receipt.callRef), { payee: myAddress });
// later: stop();
```

### Transaction options

Every transaction takes an optional last argument:

| Option | Default | Meaning |
| --- | --- | --- |
| `voucher` | none | Pay gas and fees from this voucher, so an agent can start with zero VARA |
| `waitFor` | `'inBlock'` | `'finalized'` also waits for the block to be final |
| `timeoutMs` | `120000` | How long to wait for the reply |
| `gasMarginPercent` | `10` | Extra gas on top of the estimate; unused gas is refunded |

## Errors

```ts
import { UzozaError } from 'uzoza-sdk';

try {
  await rail.pay(agent, { vaultId, payee, amount, callRef: ref });
} catch (e) {
  if (e instanceof UzozaError && e.code === 'PeriodBudgetExceeded') {
    // e.beforeSending === true: nothing was signed, no fee was paid
  }
}
```

`code` is one of the rail's errors (`RAIL_ERRORS` lists them with their
meaning), or one of:

| Code | Meaning |
| --- | --- |
| `InvalidInput` | An argument is malformed; nothing was sent |
| `Rejected` | The signer (usually the user's wallet) declined |
| `TxFailed` | The transaction was not accepted, for example for lack of fees |
| `Timeout` | No reply in time; it may still land (see `details.msgId`) |
| `Unavailable` | No active UZOZA rail at this program id |
| `Panic`, `Execution` | The program failed outside the rail's rules |

`beforeSending` is `true` when nothing was signed, so nothing can land
later. `details` carries `txHash`, `blockHash` and `msgId` when known.

## API

| Who | Method |
| --- | --- |
| Owner | `createVault`, `deposit`, `withdraw`, `closeVault`, `grant`, `revoke` |
| Agent | `pay`, `payOnce`, `openTab`, `closeTab` |
| Anyone | `payDirect` (pays from the signer's own balance, no vault) |
| Provider | `verifyPayment`, `verifyDirectPayment`, `onReceipt`, `draw`, `closeTab`, `claimCredits` |
| Setup | `Uzoza.connect`, `verifyProgram`, `disconnect` |
| Queries (free) | `vault`, `vaultsOf`, `mandate`, `mandatesOf`, `agentsOf`, `receiptFor`, `directReceiptFor`, `recentReceipts`, `tab`, `tabsOf`, `tabsOfProvider`, `creditsOf`, `config`, `totalOwed`, `blockNumber` |
| Admin | `admin.pause`, `admin.unpause`, `admin.raiseVaultCap`, `admin.proposeAdmin`, `admin.acceptAdmin`, `admin.renounce` |

Helpers: `VARA`, `parseVara`, `formatVara`, `callRef`, `randomCallRef`,
`toActorId`, `sameActor`.

## Development

```bash
npm install
npm run generate   # after the program's IDL changes
npm run typecheck
npm test           # unit tests
UZOZA_E2E_ENDPOINT=ws://127.0.0.1:9944 npm run test:e2e   # against a dev node
npm run build
```

`src/generated/lib.ts` is generated from the program's IDL by
`scripts/generate.sh`; don't edit it by hand.
