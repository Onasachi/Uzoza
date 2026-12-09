//! Calls into bridged VFT token programs (WUSDC, WUSDT).
//!
//! The bridged tokens on Vara mainnet are awesome-sails VFT programs built
//! with Sails v1, which routes a message by its service and method names as
//! SCALE strings followed by the arguments: `("Vft", "Transfer", to, value)`.
//! The reply echoes the two names, then the result. This rail is a Sails 2.0
//! program with binary headers, so it builds these messages by hand. The
//! encoding is tested against the exact code deployed on mainnet
//! (`tests/fixtures/bridged_vft.wasm`, code id `0xe3dd…06fa`).
//!
//! Every call reports whether the tokens moved:
//! - a success reply with `true`: they moved;
//! - an error reply (the token refused: no balance, no allowance, paused)
//!   or `false`: nothing moved;
//! - no clear answer: the caller decides conservatively, so the rail never
//!   owes more than it holds (an outgoing transfer counts as sent, an
//!   incoming one as not received).

use crate::state::Reply;
use sails_rs::prelude::*;

const SERVICE: &str = "Vft";
pub const TRANSFER: &str = "Transfer";
pub const TRANSFER_FROM: &str = "TransferFrom";

/// What a token call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// The token confirmed the move.
    Yes,
    /// The token refused or reported no change, or the message was never
    /// sent: nothing moved.
    No,
    /// A success reply the rail could not read.
    Unknown,
}

fn encode_call(method: &str, args: impl Encode) -> Vec<u8> {
    let mut payload = (SERVICE, method).encode();
    args.encode_to(&mut payload);
    payload
}

/// Reads a `bool` reply to `Vft/<method>`.
fn read_bool_reply(method: &str, reply: &[u8]) -> Option<bool> {
    let mut input = reply;
    let service = String::decode(&mut input).ok()?;
    let name = String::decode(&mut input).ok()?;
    if service != SERVICE || name != method {
        return None;
    }
    let ok = bool::decode(&mut input).ok()?;
    input.is_empty().then_some(ok)
}

/// `Vft/Transfer`: moves `amount` of the rail's own balance to `to`.
pub fn transfer(to: ActorId, amount: u128) -> Vec<u8> {
    encode_call(TRANSFER, (to, U256::from(amount)))
}

/// `Vft/TransferFrom`: moves `amount` from `from` to `to`, using the
/// allowance `from` gave the rail with `Vft/Approve`.
pub fn transfer_from(from: ActorId, to: ActorId, amount: u128) -> Vec<u8> {
    encode_call(TRANSFER_FROM, (from, to, U256::from(amount)))
}

/// What the reply to a `method` call says moved.
pub fn moved(method: &str, reply: Option<&Reply>) -> Moved {
    match reply {
        // Never sent.
        None => Moved::No,
        // The token ran and refused: its state is unchanged.
        Some(r) if !r.success => Moved::No,
        Some(r) => match read_bool_reply(method, &r.payload) {
            Some(true) => Moved::Yes,
            Some(false) => Moved::No,
            None => Moved::Unknown,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_sails_v1() {
        let to = ActorId::from([7u8; 32]);
        let p = transfer(to, 5);
        // "Vft" and "Transfer" as SCALE strings: compact length, then bytes.
        assert_eq!(&p[..4], &[3 << 2, b'V', b'f', b't']);
        assert_eq!(p[4], 8 << 2);
        assert_eq!(&p[5..13], b"Transfer");
        assert_eq!(&p[13..45], &[7u8; 32]);
        // U256 is 32 bytes, little-endian.
        assert_eq!(p[45], 5);
        assert!(p[46..77].iter().all(|b| *b == 0));
        assert_eq!(p.len(), 77);
    }

    #[test]
    fn reads_bool_replies_strictly() {
        let reply = |s: &str, m: &str, b: bool| (s, m, b).encode();
        assert_eq!(read_bool_reply("Transfer", &reply("Vft", "Transfer", true)), Some(true));
        assert_eq!(read_bool_reply("Transfer", &reply("Vft", "Transfer", false)), Some(false));
        // Wrong service or method, or trailing bytes: unreadable.
        assert_eq!(read_bool_reply("Transfer", &reply("Vft", "TransferFrom", true)), None);
        assert_eq!(read_bool_reply("Transfer", &reply("Other", "Transfer", true)), None);
        let mut long = reply("Vft", "Transfer", true);
        long.push(0);
        assert_eq!(read_bool_reply("Transfer", &long), None);
        assert_eq!(read_bool_reply("Transfer", &[]), None);
    }
}

#[cfg(test)]
mod moved_tests {
    use super::*;

    fn reply(success: bool, payload: Vec<u8>) -> Reply {
        Reply { success, payload, value: 0 }
    }

    #[test]
    fn classifies_replies() {
        let ok = ("Vft", "Transfer", true).encode();
        let no = ("Vft", "Transfer", false).encode();
        assert_eq!(moved(TRANSFER, None), Moved::No);
        assert_eq!(moved(TRANSFER, Some(&reply(false, ok.clone()))), Moved::No);
        assert_eq!(moved(TRANSFER, Some(&reply(true, ok))), Moved::Yes);
        assert_eq!(moved(TRANSFER, Some(&reply(true, no))), Moved::No);
        assert_eq!(moved(TRANSFER, Some(&reply(true, vec![1, 2]))), Moved::Unknown);
        let from_ok = ("Vft", "TransferFrom", true).encode();
        assert_eq!(moved(TRANSFER, Some(&reply(true, from_ok.clone()))), Moved::Unknown);
        assert_eq!(moved(TRANSFER_FROM, Some(&reply(true, from_ok))), Moved::Yes);
    }
}
