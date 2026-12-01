//! Telnet option negotiation using the RFC 1143 "Q method".
//!
//! Each option has two independent sides:
//!
//! * **Local** — whether *we* perform the option. The server asks with
//!   `DO`/`DONT`; we answer or request with `WILL`/`WONT`.
//! * **Remote** — whether the *server* performs it. The server offers with
//!   `WILL`/`WONT`; we answer or request with `DO`/`DONT`.
//!
//! The Q method tracks pending requests so that we never answer an
//! acknowledgement with another request, which is what causes negotiation
//! loops in naive implementations.

use super::decoder::Verb;
use super::encoder;

/// Which side of an option a state or change refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// We perform the option (we send WILL/WONT).
    Local,
    /// The server performs the option (we send DO/DONT).
    Remote,
}

/// RFC 1143 state for one side of one option.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum QState {
    #[default]
    No,
    Yes,
    /// We asked to disable and are waiting for the answer.
    WantNo,
    /// As `WantNo`, but we want it enabled again once answered.
    WantNoOpposite,
    /// We asked to enable and are waiting for the answer.
    WantYes,
    /// As `WantYes`, but we want it disabled once answered.
    WantYesOpposite,
}

/// Which options we are willing to enable.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OptionPolicy {
    /// Accept a server `DO` (we will perform the option).
    pub local: bool,
    /// Accept a server `WILL` (the server may perform the option).
    pub remote: bool,
}

/// An option side that became enabled or disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionChange {
    pub option: u8,
    pub side: Side,
    pub enabled: bool,
}

/// What to do after a negotiation step.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NegotiationResult {
    /// Bytes to send to the server, if any.
    pub reply: Option<[u8; 3]>,
    /// Effective state change, if any.
    pub change: Option<OptionChange>,
}

/// Outcome of one Q-method transition, independent of side.
#[derive(Debug, Default)]
struct Step {
    /// `Some(true)` sends the positive verb (WILL/DO), `Some(false)` the negative.
    send: Option<bool>,
    /// `Some(enabled)` when the option became enabled or disabled.
    changed: Option<bool>,
}

impl QState {
    /// The peer sent the positive verb (WILL for remote, DO for local).
    fn on_positive(&mut self, accept: bool) -> Step {
        use QState::*;
        match *self {
            No if accept => {
                *self = Yes;
                Step {
                    send: Some(true),
                    changed: Some(true),
                }
            }
            No => Step {
                send: Some(false),
                changed: None,
            },
            Yes => Step::default(),
            // Error in the peer: our "disable" was answered with "enable".
            WantNo => {
                *self = No;
                Step::default()
            }
            WantNoOpposite | WantYes => {
                *self = Yes;
                Step {
                    send: None,
                    changed: Some(true),
                }
            }
            WantYesOpposite => {
                *self = WantNo;
                Step {
                    send: Some(false),
                    changed: None,
                }
            }
        }
    }

    /// The peer sent the negative verb (WONT for remote, DONT for local).
    fn on_negative(&mut self) -> Step {
        use QState::*;
        match *self {
            No => Step::default(),
            Yes => {
                *self = No;
                Step {
                    send: Some(false),
                    changed: Some(false),
                }
            }
            WantNo | WantYes | WantYesOpposite => {
                *self = No;
                Step::default()
            }
            WantNoOpposite => {
                *self = WantYes;
                Step {
                    send: Some(true),
                    changed: None,
                }
            }
        }
    }

    /// We want the option enabled.
    fn request_enable(&mut self) -> Step {
        use QState::*;
        match *self {
            No => {
                *self = WantYes;
                Step {
                    send: Some(true),
                    changed: None,
                }
            }
            WantNo => {
                *self = WantNoOpposite;
                Step::default()
            }
            WantYesOpposite => {
                *self = WantYes;
                Step::default()
            }
            Yes | WantNoOpposite | WantYes => Step::default(),
        }
    }

    /// We want the option disabled.
    fn request_disable(&mut self) -> Step {
        use QState::*;
        match *self {
            Yes => {
                *self = WantNo;
                Step {
                    send: Some(false),
                    changed: Some(false),
                }
            }
            WantNoOpposite => {
                *self = WantNo;
                Step::default()
            }
            WantYes => {
                *self = WantYesOpposite;
                Step::default()
            }
            No | WantNo | WantYesOpposite => Step::default(),
        }
    }
}

/// Per-connection negotiation state for all 256 options.
#[derive(Debug, Clone)]
pub struct Negotiator {
    local: [QState; 256],
    remote: [QState; 256],
    policy: [OptionPolicy; 256],
}

impl Default for Negotiator {
    fn default() -> Self {
        Self {
            local: [QState::No; 256],
            remote: [QState::No; 256],
            policy: [OptionPolicy::default(); 256],
        }
    }
}

impl Negotiator {
    /// A negotiator that refuses every option until a policy is set.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_policy(&mut self, option: u8, policy: OptionPolicy) {
        self.policy[usize::from(option)] = policy;
    }

    pub fn policy(&self, option: u8) -> OptionPolicy {
        self.policy[usize::from(option)]
    }

    pub fn state(&self, side: Side, option: u8) -> QState {
        match side {
            Side::Local => self.local[usize::from(option)],
            Side::Remote => self.remote[usize::from(option)],
        }
    }

    pub fn is_enabled(&self, side: Side, option: u8) -> bool {
        self.state(side, option) == QState::Yes
    }

    /// Handles a negotiation received from the server.
    pub fn receive(&mut self, verb: Verb, option: u8) -> NegotiationResult {
        let policy = self.policy(option);
        let index = usize::from(option);
        let (side, step) = match verb {
            Verb::Will => (Side::Remote, self.remote[index].on_positive(policy.remote)),
            Verb::Wont => (Side::Remote, self.remote[index].on_negative()),
            Verb::Do => (Side::Local, self.local[index].on_positive(policy.local)),
            Verb::Dont => (Side::Local, self.local[index].on_negative()),
        };
        Self::result(side, option, step)
    }

    /// Asks to enable (`enable = true`) or disable an option side.
    ///
    /// Requests that are already satisfied or pending produce no reply.
    pub fn request(&mut self, side: Side, option: u8, enable: bool) -> NegotiationResult {
        let state = match side {
            Side::Local => &mut self.local[usize::from(option)],
            Side::Remote => &mut self.remote[usize::from(option)],
        };
        let step = if enable {
            state.request_enable()
        } else {
            state.request_disable()
        };
        Self::result(side, option, step)
    }

    fn result(side: Side, option: u8, step: Step) -> NegotiationResult {
        let reply = step.send.map(|positive| {
            let verb = match (side, positive) {
                (Side::Local, true) => Verb::Will,
                (Side::Local, false) => Verb::Wont,
                (Side::Remote, true) => Verb::Do,
                (Side::Remote, false) => Verb::Dont,
            };
            encoder::negotiation(verb, option)
        });
        let change = step.changed.map(|enabled| OptionChange {
            option,
            side,
            enabled,
        });
        NegotiationResult { reply, change }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telnet::commands::{DO, DONT, IAC, WILL, WONT, option};

    const OPT: u8 = option::ECHO;

    fn accepting() -> Negotiator {
        let mut negotiator = Negotiator::new();
        negotiator.set_policy(
            OPT,
            OptionPolicy {
                local: true,
                remote: true,
            },
        );
        negotiator
    }

    fn change(side: Side, enabled: bool) -> Option<OptionChange> {
        Some(OptionChange {
            option: OPT,
            side,
            enabled,
        })
    }

    #[test]
    fn refuses_options_without_policy() {
        let mut n = Negotiator::new();
        let r = n.receive(Verb::Will, OPT);
        assert_eq!(r.reply, Some([IAC, DONT, OPT]));
        assert_eq!(r.change, None);
        let r = n.receive(Verb::Do, OPT);
        assert_eq!(r.reply, Some([IAC, WONT, OPT]));
        assert!(!n.is_enabled(Side::Remote, OPT));
        assert!(!n.is_enabled(Side::Local, OPT));
    }

    #[test]
    fn accepts_options_in_policy() {
        let mut n = accepting();
        let r = n.receive(Verb::Will, OPT);
        assert_eq!(r.reply, Some([IAC, DO, OPT]));
        assert_eq!(r.change, change(Side::Remote, true));
        let r = n.receive(Verb::Do, OPT);
        assert_eq!(r.reply, Some([IAC, WILL, OPT]));
        assert_eq!(r.change, change(Side::Local, true));
    }

    #[test]
    fn repeated_will_is_not_acknowledged_again() {
        // This is the loop-protection property of RFC 1143.
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        assert_eq!(n.receive(Verb::Will, OPT), NegotiationResult::default());
        n.receive(Verb::Do, OPT);
        assert_eq!(n.receive(Verb::Do, OPT), NegotiationResult::default());
    }

    #[test]
    fn wont_and_dont_when_disabled_are_ignored() {
        let mut n = accepting();
        assert_eq!(n.receive(Verb::Wont, OPT), NegotiationResult::default());
        assert_eq!(n.receive(Verb::Dont, OPT), NegotiationResult::default());
    }

    #[test]
    fn server_disabling_an_enabled_option_is_acknowledged() {
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        let r = n.receive(Verb::Wont, OPT);
        assert_eq!(r.reply, Some([IAC, DONT, OPT]));
        assert_eq!(r.change, change(Side::Remote, false));

        n.receive(Verb::Do, OPT);
        let r = n.receive(Verb::Dont, OPT);
        assert_eq!(r.reply, Some([IAC, WONT, OPT]));
        assert_eq!(r.change, change(Side::Local, false));
    }

    #[test]
    fn our_enable_request_then_server_agrees() {
        let mut n = accepting();
        let r = n.request(Side::Remote, OPT, true);
        assert_eq!(r.reply, Some([IAC, DO, OPT]));
        assert_eq!(n.state(Side::Remote, OPT), QState::WantYes);
        // Asking again while pending sends nothing.
        assert_eq!(
            n.request(Side::Remote, OPT, true),
            NegotiationResult::default()
        );
        // The server's WILL is the acknowledgement: no reply.
        let r = n.receive(Verb::Will, OPT);
        assert_eq!(r.reply, None);
        assert_eq!(r.change, change(Side::Remote, true));
    }

    #[test]
    fn our_enable_request_then_server_refuses() {
        let mut n = accepting();
        n.request(Side::Local, OPT, true);
        assert_eq!(n.receive(Verb::Dont, OPT), NegotiationResult::default());
        assert_eq!(n.state(Side::Local, OPT), QState::No);
    }

    #[test]
    fn our_disable_request() {
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        let r = n.request(Side::Remote, OPT, false);
        assert_eq!(r.reply, Some([IAC, DONT, OPT]));
        assert_eq!(r.change, change(Side::Remote, false));
        assert_eq!(n.state(Side::Remote, OPT), QState::WantNo);
        assert_eq!(n.receive(Verb::Wont, OPT), NegotiationResult::default());
        assert_eq!(n.state(Side::Remote, OPT), QState::No);
    }

    #[test]
    fn change_of_mind_while_pending_enable() {
        let mut n = accepting();
        n.request(Side::Remote, OPT, true); // WantYes
        n.request(Side::Remote, OPT, false); // WantYesOpposite
        assert_eq!(n.state(Side::Remote, OPT), QState::WantYesOpposite);
        // Server agrees; we immediately ask to turn it off again.
        let r = n.receive(Verb::Will, OPT);
        assert_eq!(r.reply, Some([IAC, DONT, OPT]));
        assert_eq!(r.change, None);
        assert_eq!(n.state(Side::Remote, OPT), QState::WantNo);
    }

    #[test]
    fn change_of_mind_while_pending_disable() {
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        n.request(Side::Remote, OPT, false); // WantNo
        n.request(Side::Remote, OPT, true); // WantNoOpposite
        let r = n.receive(Verb::Wont, OPT);
        assert_eq!(r.reply, Some([IAC, DO, OPT]));
        assert_eq!(n.state(Side::Remote, OPT), QState::WantYes);
        // Alternatively the server answers WILL (an error), which leaves it on.
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        n.request(Side::Remote, OPT, false);
        n.request(Side::Remote, OPT, true);
        let r = n.receive(Verb::Will, OPT);
        assert_eq!(r.reply, None);
        assert_eq!(r.change, change(Side::Remote, true));
    }

    #[test]
    fn will_answering_our_dont_is_treated_as_no() {
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        n.request(Side::Remote, OPT, false);
        assert_eq!(n.receive(Verb::Will, OPT), NegotiationResult::default());
        assert_eq!(n.state(Side::Remote, OPT), QState::No);
    }

    #[test]
    fn redundant_requests_send_nothing() {
        let mut n = accepting();
        assert_eq!(
            n.request(Side::Local, OPT, false),
            NegotiationResult::default()
        );
        n.receive(Verb::Do, OPT);
        assert_eq!(
            n.request(Side::Local, OPT, true),
            NegotiationResult::default()
        );
    }

    #[test]
    fn sides_are_independent() {
        let mut n = accepting();
        n.receive(Verb::Will, OPT);
        assert!(n.is_enabled(Side::Remote, OPT));
        assert!(!n.is_enabled(Side::Local, OPT));
    }
}
