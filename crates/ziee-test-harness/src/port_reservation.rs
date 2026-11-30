//! Port claiming for the SDK test harness — the seam the reservation fix lands in.
//!
//! ## The contract every correct claim MUST guarantee
//!
//! **MUST be exclusive across threads AND processes — the port is dead from the
//! moment it is returned until the caller's child has bound it.**
//!
//! The harness hands the returned port to `plan_spawn`, writes a config file and
//! only THEN spawns the child: for that whole pick-to-bind window the port must
//! belong to THIS caller, so no other harness process (and no other thread in a
//! parallel suite) may hand out the same number. That is what makes
//! `claim_port` a RESERVATION, not a check.
//!
//! ## BASE semantics — the defect being measured
//!
//! The current implementation satisfies none of the above: it returns
//! `preferred[0]` UNVERIFIED — no probe, no reservation, no exclusivity at all.
//! It simply trusts the caller's word that the port is free, which is exactly
//! the posture of the `portpicker::pick_unused_port()` it stands in for (a
//! CHECK, not a reservation: the picker binds, drops and *tells you* the port is
//! free; nothing keeps it free).
//!
//! Consequence, deterministic under the seam: two concurrent spawns (in-binary
//! or cross-process) that prefer the same port BOTH receive it. One child binds;
//! the other child exits `BIND-FAILED`; yet the loser's `start()` still returns
//! `Ok` with the aliased base URL, because its readiness poll is answered by the
//! winner's server (any HTTP 200 declares ready). A real app then 409/403s in
//! `setup/admin creates the owner` — the aliased owner creation.
//!
//! The eventual fix replaces ONLY the body of [`claim_port`] (or adds the claim
//! body above the return): the signature, the call site in `TestHarness::start`
//! and the test seam all stay.
//!
//! The `preferred` list exists so a caller can make the pick DETERMINISTIC for
//! tests (see `crate::__set_port_preference_for_test`): an empty list means
//! "I have no preference — give me any free port".

/// Claim one port for a spawn, returning the number the caller's child must
/// bind. See the module docs for the exclusivity contract and the BASE defect.
pub fn claim_port(preferred: &[u16]) -> u16 {
    if let Some(&first) = preferred.first() {
        // BASE semantics (the defect): take the caller's word that the port is
        // free — no probe, no reservation, no exclusivity. Mirrors "the picker
        // checked, so it must be free".
        first
    } else {
        portpicker::pick_unused_port().expect("No free TCP port available for TestServer")
    }
}
