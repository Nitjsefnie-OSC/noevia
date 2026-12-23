//! Taking over another computer for a while, and giving it back.
//!
//! Two sides use this crate. The **hand** is a small program on that computer (`bins/novie-hand`): it owns the rules in
//! [`visit`] and moves the mouse. The **web server** in between only carries messages ([`wire`]).
//!
//! The hand trusts nobody in between. It makes the challenge, checks the person's passkey against its own list
//! ([`keyring`]), counts the time and ends the hold. A web server that was broken into can ask, and gets nowhere
//! without the person's touch.

pub mod keyring;
pub mod visit;
pub mod wire;
