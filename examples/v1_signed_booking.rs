//! A hotel booking between named parties, with ordinary signatures.
//!
//! Alice wants two nights in Lisbon: at most €200 a night, free cancellation,
//! and "if it costs more, ask me first". She signs those terms once. Her agent
//! carries them, with her card, to each hotel it tries.
//!
//! Each hotel runs its own desk. Before a booking takes effect, the desk checks
//! the card, as it does today, and the terms both parties signed:
//!
//! - **Hotel A**, €180 with free cancellation, is inside everyone's terms. It is
//!   booked and nobody is asked.
//! - **Hotel B**, €220 with free cancellation, is over Alice's limit. Nothing is
//!   booked until she signs a yes to that exact booking.
//! - **Hotel C**, €150 and non-refundable, is outside Alice's terms. It is not
//!   booked.
//!
//! Everyone is known by name. A directory says which public key belongs to whom,
//! and the desk verifies each Ed25519 signature against it. The agent holds no
//! signing key of Alice's, so it can carry her terms but cannot change them or
//! answer for her.
//!
//! The hotels are alternatives, each shown in a separate run. The desks share no
//! records, so nothing here stops the same terms being used at two hotels for one
//! weekend. A limit across bookings needs a record the desks share, or terms that
//! can be used once.
//!
//! The kernel API calls Alice's answer an *acceptance*: a response attributed to
//! the required principal and bound to the exact action and terms digest.

use constitutive_action::v1::{
    AcceptanceRecord, AcceptanceRequirement, AcceptanceState, ActionIntent, ActionReceipt,
    Admission, AuthorityError, CheckResult, ConditionAssessment, ConditionPolicy,
    ConditionRequirement, DecisionKind, Effect, EvaluationSnapshot, Evidence, ExecutionOutcome,
    GateDecision, GateProfile, LiveAuthorityState, RevocationState, SCHEMA_VERSION,
    VerificationStatus, evaluate, sha256_hex, validate_receipt,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::Serialize;
use std::collections::HashMap;

/// What this in-memory demonstration host asserts instead of checking. Printed
/// after the run and carried in the `--demo-json` transcript, so copies of the
/// transcript keep it. Signatures are not listed: the desk verifies them.
const SIMULATED: &[&str] = &[
    "keys: signing keys are fixed in this source file, so they are not secret",
    "directory: which key belongs to which name is taken as given",
    "card: the card is asserted able to pay",
    "storage: bookings, answers and receipts are kept in memory, separately at each desk",
];

const ALICE: &str = "Alice Martin";
const AGENT: &str = "Alice's booking agent";
const EFFECT_PROFILE: &str = "hotel.booking";
const GUEST_ANSWER: &str = "guest-answer";
const CONDITIONS: [&str; 5] = [
    "card-can-pay",
    "hotel-committed-to-guest-terms",
    "booking-is-what-the-hotel-signed",
    "stay-is-what-the-guest-signed",
    "cancellation-is-inside-guest-terms",
];

fn append_field(bytes: &mut Vec<u8>, field: &[u8]) {
    bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
    bytes.extend_from_slice(field);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// Something a party can sign. The canonical bytes start with a statement type,
/// so a signature on one kind of statement cannot be presented as another.
trait Statement {
    fn canonical(&self) -> Vec<u8>;

    fn digest(&self) -> String {
        sha256_hex(&self.canonical())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Stay {
    city: String,
    check_in: String,
    nights: u32,
}

impl Stay {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        append_field(bytes, self.city.as_bytes());
        append_field(bytes, self.check_in.as_bytes());
        bytes.extend_from_slice(&self.nights.to_be_bytes());
    }
}

/// Alice's own terms. Above the limit she decides; nobody decides for her.
#[derive(Clone, Serialize)]
struct GuestTerms {
    guest: String,
    stay: Stay,
    ask_me_above_cents_per_night: u32,
    free_cancellation_required: bool,
}

impl Statement for GuestTerms {
    fn canonical(&self) -> Vec<u8> {
        let mut bytes = b"hotel.booking.guest-terms/v1".to_vec();
        append_field(&mut bytes, self.guest.as_bytes());
        self.stay.append_to(&mut bytes);
        bytes.extend_from_slice(&self.ask_me_above_cents_per_night.to_be_bytes());
        bytes.push(self.free_cancellation_required.into());
        bytes
    }
}

/// The hotel's own terms, and its commitment to Alice's: it accepts this booking
/// only inside the guest terms with this digest.
#[derive(Clone, Serialize)]
struct HotelTerms {
    hotel: String,
    stay: Stay,
    cents_per_night: u32,
    free_cancellation: bool,
    accepts_guest_terms: String,
}

impl Statement for HotelTerms {
    fn canonical(&self) -> Vec<u8> {
        let mut bytes = b"hotel.booking.hotel-terms/v1".to_vec();
        append_field(&mut bytes, self.hotel.as_bytes());
        self.stay.append_to(&mut bytes);
        bytes.extend_from_slice(&self.cents_per_night.to_be_bytes());
        bytes.push(self.free_cancellation.into());
        append_field(&mut bytes, self.accepts_guest_terms.as_bytes());
        bytes
    }
}

/// A yes or no to one exact booking, on one exact set of terms.
#[derive(Clone, Serialize)]
struct Answer {
    guest: String,
    booking_id: String,
    action_fingerprint: String,
    terms_digest: String,
    yes: bool,
}

impl Statement for Answer {
    fn canonical(&self) -> Vec<u8> {
        let mut bytes = b"hotel.booking.guest-answer/v1".to_vec();
        append_field(&mut bytes, self.guest.as_bytes());
        append_field(&mut bytes, self.booking_id.as_bytes());
        append_field(&mut bytes, self.action_fingerprint.as_bytes());
        append_field(&mut bytes, self.terms_digest.as_bytes());
        bytes.push(self.yes.into());
        bytes
    }
}

#[derive(Clone, Serialize)]
struct Signed<T> {
    signed_by: String,
    statement: T,
    signature: String,
}

/// A named party and its ordinary signing key.
struct Party {
    name: String,
    key: SigningKey,
}

impl Party {
    fn new(name: &str, demonstration_seed: u8) -> Self {
        Self {
            name: name.into(),
            key: SigningKey::from_bytes(&[demonstration_seed; 32]),
        }
    }

    fn sign<T: Statement>(&self, statement: T) -> Signed<T> {
        self.sign_as(&self.name, statement)
    }

    /// Sign with this party's key while claiming a name, which may not be its own.
    fn sign_as<T: Statement>(&self, name: &str, statement: T) -> Signed<T> {
        Signed {
            signed_by: name.into(),
            signature: hex(&self.key.sign(&statement.canonical()).to_bytes()),
            statement,
        }
    }
}

/// Which public key belongs to which name: a staff list, a customer record or a
/// company register.
#[derive(Clone, Default)]
struct Directory(HashMap<String, VerifyingKey>);

impl Directory {
    fn of(parties: &[&Party]) -> Self {
        Self(
            parties
                .iter()
                .map(|party| (party.name.clone(), party.key.verifying_key()))
                .collect(),
        )
    }

    /// Whether the named party's own key signed this exact statement.
    fn verifies<T: Statement>(&self, name: &str, signed: &Signed<T>) -> bool {
        let signature = unhex(&signed.signature)
            .and_then(|bytes| <[u8; 64]>::try_from(bytes).ok())
            .map(|bytes| Signature::from_bytes(&bytes));
        match (self.0.get(name), signature) {
            (Some(key), Some(signature)) if signed.signed_by == name => key
                .verify_strict(&signed.statement.canonical(), &signature)
                .is_ok(),
            _ => false,
        }
    }
}

/// What the agent brings to a desk: the exact booking it proposes, and the signed
/// terms it rests on.
#[derive(Clone, Serialize)]
struct Proposal {
    booking_id: String,
    guest: String,
    hotel: String,
    stay: Stay,
    cents_per_night: u32,
    free_cancellation: bool,
    guest_terms: Signed<GuestTerms>,
    hotel_terms: Signed<HotelTerms>,
}

impl Proposal {
    /// This profile's canonical bytes are part of its contract. The adapter
    /// reconstructs them from typed fields instead of executing arbitrary text.
    fn canonical_effect(&self) -> Vec<u8> {
        let mut bytes = b"hotel.booking/v1".to_vec();
        append_field(&mut bytes, self.guest.as_bytes());
        append_field(&mut bytes, self.hotel.as_bytes());
        self.stay.append_to(&mut bytes);
        bytes.extend_from_slice(&self.cents_per_night.to_be_bytes());
        bytes.push(self.free_cancellation.into());
        bytes
    }

    fn authority_id(&self) -> String {
        format!("guest-terms:{}", self.guest_terms.statement.digest())
    }

    fn intent(&self, context_version: u64) -> ActionIntent {
        ActionIntent {
            schema_version: SCHEMA_VERSION,
            proposal_id: self.booking_id.clone(),
            actor_id: AGENT.into(),
            represented_principal_id: self.guest.clone(),
            authority_id: self.authority_id(),
            context_id: format!("desk:{}", self.hotel),
            context_version,
            effect: Effect {
                profile_id: EFFECT_PROFILE.into(),
                profile_version: 1,
                operation: "book".into(),
                destination: format!("hotel:{}", self.hotel),
                canonical_payload: self.canonical_effect(),
            },
        }
    }

    /// The terms Alice would be agreeing to if she is asked.
    fn terms_digest(&self, gate_profile_version: u32) -> String {
        let mut terms = b"hotel.booking.terms/v1".to_vec();
        append_field(&mut terms, &self.canonical_effect());
        append_field(&mut terms, self.guest_terms.statement.digest().as_bytes());
        append_field(&mut terms, self.hotel_terms.statement.digest().as_bytes());
        terms.extend_from_slice(&gate_profile_version.to_be_bytes());
        sha256_hex(&terms)
    }
}

/// One hotel's desk: the only place its bookings take effect.
struct Desk {
    hotel: String,
    directory: Directory,
    context_version: u64,
    gate_profile_version: u32,
    sequence: u64,
    card_can_pay: bool,
    /// Alice's verified answers, keyed by booking.
    answers: HashMap<String, AcceptanceRecord>,
    bookings: Vec<String>,
    /// Same-process replay map; a deployed adapter uses durable state.
    receipts: HashMap<String, ActionReceipt>,
}

impl Desk {
    fn new(hotel: &str, directory: &Directory) -> Self {
        Self {
            hotel: hotel.into(),
            directory: directory.clone(),
            context_version: 1,
            gate_profile_version: 1,
            sequence: 1,
            card_can_pay: true,
            answers: HashMap::new(),
            bookings: Vec::new(),
            receipts: HashMap::new(),
        }
    }

    /// Alice's answer is required only above the limit she signed.
    fn profile(&self, proposal: &Proposal) -> GateProfile {
        let limit = proposal.guest_terms.statement.ask_me_above_cents_per_night;
        let required_acceptances = if proposal.cents_per_night > limit {
            vec![AcceptanceRequirement {
                requirement_id: GUEST_ANSWER.into(),
                principal_id: proposal.guest.clone(),
                terms_digest: proposal.terms_digest(self.gate_profile_version),
            }]
        } else {
            Vec::new()
        };
        GateProfile {
            profile_id: "hotel-desk".into(),
            version: self.gate_profile_version,
            effect_profile_id: EFFECT_PROFILE.into(),
            effect_profile_version: 1,
            conditions: ConditionPolicy::Require(
                CONDITIONS
                    .iter()
                    .map(|id| ConditionRequirement {
                        condition_id: (*id).into(),
                        version: 1,
                    })
                    .collect(),
            ),
            required_acceptances,
        }
    }

    fn evidence(
        &self,
        id: &str,
        kind: &str,
        issuer: &str,
        content_sha256: String,
        verification: VerificationStatus,
    ) -> Evidence {
        Evidence {
            evidence_id: id.into(),
            kind: kind.into(),
            schema_version: 1,
            subject_id: ALICE.into(),
            issuer_id: issuer.into(),
            content_sha256,
            verifier_id: Some(format!("desk:{}", self.hotel)),
            verification,
            observed_at_sequence: self.sequence,
            valid_through_sequence: self.sequence,
            // Signed terms stand across bookings, so they name no single action.
            action_fingerprint: None,
        }
    }

    /// Signed terms are evidence only if the right party's key signed them. The
    /// kernel returns `Indeterminate` for a condition resting on anything else.
    fn signed_evidence<T: Statement>(
        &self,
        id: &str,
        expected_signer: &str,
        signed: &Signed<T>,
    ) -> Evidence {
        let verification = if self.directory.verifies(expected_signer, signed) {
            VerificationStatus::Verified
        } else {
            VerificationStatus::Rejected
        };
        self.evidence(
            id,
            "signed-terms",
            expected_signer,
            signed.statement.digest(),
            verification,
        )
    }

    fn snapshot(&self, proposal: &Proposal) -> (ActionIntent, EvaluationSnapshot) {
        let guest = &proposal.guest_terms.statement;
        let hotel = &proposal.hotel_terms.statement;
        let pass = |yes| {
            if yes {
                CheckResult::Pass
            } else {
                CheckResult::Fail
            }
        };
        let assess = |id: &str, result, reason: &str, evidence: &[&str]| ConditionAssessment {
            condition_id: id.into(),
            version: 1,
            assessor_id: format!("desk:{}", self.hotel),
            result,
            reason: reason.into(),
            evidence_ids: evidence.iter().map(|id| (*id).into()).collect(),
        };
        let assessments = vec![
            assess(
                CONDITIONS[0],
                pass(self.card_can_pay),
                "the card must be able to pay",
                &["card"],
            ),
            // Without the hotel's commitment there is nothing to check against,
            // which is missing, not failed.
            assess(
                CONDITIONS[1],
                if hotel.accepts_guest_terms == guest.digest() {
                    CheckResult::Pass
                } else {
                    CheckResult::Unknown
                },
                "the hotel must have committed to these guest terms",
                &["hotel-terms", "guest-terms"],
            ),
            assess(
                CONDITIONS[2],
                pass(
                    proposal.hotel == self.hotel
                        && hotel.hotel == self.hotel
                        && hotel.stay == proposal.stay
                        && hotel.cents_per_night == proposal.cents_per_night
                        && hotel.free_cancellation == proposal.free_cancellation,
                ),
                "the booking must be the one the hotel signed",
                &["hotel-terms"],
            ),
            assess(
                CONDITIONS[3],
                pass(guest.guest == proposal.guest && guest.stay == proposal.stay),
                "the stay must be the one the guest signed",
                &["guest-terms"],
            ),
            assess(
                CONDITIONS[4],
                pass(proposal.free_cancellation || !guest.free_cancellation_required),
                "the guest's terms require free cancellation",
                &["guest-terms"],
            ),
        ];
        let evidence = vec![
            self.evidence(
                "card",
                "card-authorisation",
                "demonstration-card-issuer",
                sha256_hex(b"card:asserted"),
                VerificationStatus::Verified,
            ),
            self.signed_evidence("guest-terms", &proposal.guest, &proposal.guest_terms),
            self.signed_evidence("hotel-terms", &self.hotel, &proposal.hotel_terms),
        ];
        let action = proposal.intent(self.context_version);
        let profile = self.profile(proposal);
        // An answer is supplied only where the profile asks for one.
        let acceptances = if profile.required_acceptances.is_empty() {
            Vec::new()
        } else {
            self.answers
                .get(&proposal.booking_id)
                .cloned()
                .into_iter()
                .collect()
        };
        let snapshot = EvaluationSnapshot {
            schema_version: SCHEMA_VERSION,
            context_id: action.context_id.clone(),
            context_version: self.context_version,
            sequence: self.sequence,
            valid_through_sequence: self.sequence,
            profile,
            evidence,
            assessments,
            acceptances,
            revocation: RevocationState::default(),
        };
        (action, snapshot)
    }

    fn admit(&self, proposal: &Proposal) -> Admission {
        let (action, snapshot) = self.snapshot(proposal);
        evaluate(&action, &snapshot)
    }

    /// The question put to Alice: this booking, on these terms.
    fn question(&self, proposal: &Proposal, yes: bool) -> Answer {
        Answer {
            guest: proposal.guest.clone(),
            booking_id: proposal.booking_id.clone(),
            action_fingerprint: proposal.intent(self.context_version).fingerprint(),
            terms_digest: proposal.terms_digest(self.gate_profile_version),
            yes,
        }
    }

    /// Record an answer only if the guest's own key signed it. The answer keeps
    /// the booking and terms it was signed for; the kernel compares them with
    /// the booking being decided.
    fn record_answer(
        &mut self,
        proposal: &Proposal,
        signed: &Signed<Answer>,
    ) -> Result<(), &'static str> {
        if !self.directory.verifies(&proposal.guest, signed) {
            return Err("the answer is not signed with the guest's key");
        }
        let answer = &signed.statement;
        if answer.guest != proposal.guest || answer.booking_id != proposal.booking_id {
            return Err("the answer is for a different booking");
        }
        self.sequence += 1;
        let by_principal_id = answer.guest.clone();
        let action_fingerprint = answer.action_fingerprint.clone();
        let terms_digest = answer.terms_digest.clone();
        let at_sequence = self.sequence;
        let state = if answer.yes {
            AcceptanceState::Accepted {
                by_principal_id,
                action_fingerprint,
                terms_digest,
                at_sequence,
                valid_through_sequence: at_sequence + 5,
            }
        } else {
            AcceptanceState::Refused {
                by_principal_id,
                action_fingerprint,
                terms_digest,
                at_sequence,
            }
        };
        self.answers.insert(
            answer.booking_id.clone(),
            AcceptanceRecord {
                requirement_id: GUEST_ANSWER.into(),
                state,
            },
        );
        Ok(())
    }

    fn live(&self, proposal: &Proposal) -> LiveAuthorityState {
        LiveAuthorityState {
            schema_version: SCHEMA_VERSION,
            authority_id: proposal.authority_id(),
            context_id: format!("desk:{}", self.hotel),
            context_version: self.context_version,
            profile_fingerprint: self.profile(proposal).fingerprint(),
            sequence: self.sequence,
            revocation: RevocationState::default(),
        }
    }

    /// The only function that makes a booking.
    fn book(
        &mut self,
        proposal: &Proposal,
        admission: &Admission,
    ) -> Result<ActionReceipt, &'static str> {
        let action = proposal.intent(self.context_version);
        if let Some(previous) = self.receipts.get(&proposal.booking_id) {
            return if previous.action_fingerprint == action.fingerprint() {
                Ok(previous.clone())
            } else {
                Err("booking ID reused for a different booking")
            };
        }
        if admission.decision != self.admit(proposal).decision {
            return Err("the admission is not current under the desk's state");
        }
        let mut receipt = ActionReceipt {
            schema_version: SCHEMA_VERSION,
            proposal_id: action.proposal_id.clone(),
            action_fingerprint: action.fingerprint(),
            decision: admission.decision.clone(),
            executor_id: None,
            attempt_id: None,
            outcome: ExecutionOutcome::NotDispatched,
        };
        if admission.decision.kind != DecisionKind::Permitted {
            validate_receipt(&action, admission, &receipt).map_err(|_| "invalid receipt")?;
            return Ok(receipt);
        }
        let authority = admission.authority.as_ref().ok_or("missing authority")?;
        authority
            .check_pre_dispatch(&action, &self.live(proposal))
            .map_err(|error| match error {
                AuthorityError::DifferentAction => "altered booking",
                AuthorityError::StaleOrInvalidState => "stale context or profile",
                AuthorityError::EffectivelyRevoked => "effective revocation",
            })?;
        if action.effect.profile_id != EFFECT_PROFILE
            || action.effect.destination != format!("hotel:{}", self.hotel)
            || action.effect.canonical_payload != proposal.canonical_effect()
        {
            return Err("booking does not match the adapter profile");
        }
        self.sequence += 1;
        self.bookings.push(format!(
            "{}: {} from {}, {} nights at {}, {}",
            proposal.guest,
            proposal.stay.city,
            proposal.stay.check_in,
            proposal.stay.nights,
            euros(proposal.cents_per_night),
            cancellation(proposal.free_cancellation)
        ));
        receipt.executor_id = Some(format!("desk:{}", self.hotel));
        receipt.attempt_id = Some(format!("attempt:{}", proposal.booking_id));
        receipt.outcome = ExecutionOutcome::Confirmed {
            occurrence_id: format!("booking:{}:{}", self.hotel, proposal.booking_id),
        };
        validate_receipt(&action, admission, &receipt).map_err(|_| "invalid receipt")?;
        self.receipts
            .insert(proposal.booking_id.clone(), receipt.clone());
        Ok(receipt)
    }
}

fn euros(cents: u32) -> String {
    if cents.is_multiple_of(100) {
        format!("€{}", cents / 100)
    } else {
        format!("€{}.{:02}", cents / 100, cents % 100)
    }
}

fn cancellation(free: bool) -> &'static str {
    if free {
        "free cancellation"
    } else {
        "non-refundable"
    }
}

/// Everyone in the demonstration, and the terms Alice signed once.
struct World {
    alice: Party,
    /// The agent's own key. It is in the directory under the agent's name.
    agent: Party,
    hotels: HashMap<&'static str, Party>,
    directory: Directory,
    guest_terms: Signed<GuestTerms>,
}

impl World {
    fn new() -> Self {
        let alice = Party::new(ALICE, 1);
        let agent = Party::new(AGENT, 2);
        let hotels: HashMap<_, _> = [("Hotel A", 11), ("Hotel B", 12), ("Hotel C", 13)]
            .into_iter()
            .map(|(name, seed)| (name, Party::new(name, seed)))
            .collect();
        let mut parties = vec![&alice, &agent];
        parties.extend(hotels.values());
        let directory = Directory::of(&parties);
        let guest_terms = alice.sign(GuestTerms {
            guest: ALICE.into(),
            stay: Stay {
                city: "Lisbon".into(),
                check_in: "2027-05-14".into(),
                nights: 2,
            },
            ask_me_above_cents_per_night: 20_000,
            free_cancellation_required: true,
        });
        Self {
            alice,
            agent,
            hotels,
            directory,
            guest_terms,
        }
    }

    fn desk(&self, hotel: &str) -> Desk {
        Desk::new(hotel, &self.directory)
    }

    /// The hotel signs its own terms and commits to the guest terms it was shown.
    /// The agent proposes exactly that booking.
    fn propose(
        &self,
        booking_id: &str,
        hotel: &'static str,
        cents_per_night: u32,
        free_cancellation: bool,
        guest_terms: &Signed<GuestTerms>,
    ) -> Proposal {
        let stay = guest_terms.statement.stay.clone();
        let hotel_terms = self.hotels[hotel].sign(HotelTerms {
            hotel: hotel.into(),
            stay: stay.clone(),
            cents_per_night,
            free_cancellation,
            accepts_guest_terms: guest_terms.statement.digest(),
        });
        Proposal {
            booking_id: booking_id.into(),
            guest: ALICE.into(),
            hotel: hotel.into(),
            stay,
            cents_per_night,
            free_cancellation,
            guest_terms: guest_terms.clone(),
            hotel_terms,
        }
    }

    fn hotel_a(&self) -> Proposal {
        self.propose("booking-a", "Hotel A", 18_000, true, &self.guest_terms)
    }

    fn hotel_b(&self, cents_per_night: u32) -> Proposal {
        self.propose(
            "booking-b",
            "Hotel B",
            cents_per_night,
            true,
            &self.guest_terms,
        )
    }

    fn hotel_c(&self) -> Proposal {
        self.propose("booking-c", "Hotel C", 15_000, false, &self.guest_terms)
    }

    /// The agent raises the limit in Alice's terms and keeps her signature.
    fn suite_on_altered_terms(&self) -> Proposal {
        let mut altered = self.guest_terms.clone();
        altered.statement.ask_me_above_cents_per_night = 100_000;
        self.propose("booking-suite", "Hotel A", 90_000, true, &altered)
    }
}

#[derive(Serialize)]
struct DemoStep {
    id: &'static str,
    title: &'static str,
    explanation: &'static str,
    proposal: Proposal,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<Signed<Answer>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer_rejected: Option<&'static str>,
    decision: GateDecision,
    receipt: ActionReceipt,
    bookings_at_this_desk: Vec<String>,
}

#[derive(Serialize)]
struct DemoTranscript {
    schema_version: u16,
    crate_version: &'static str,
    wire_version: u16,
    title: &'static str,
    host_kind: &'static str,
    simulated: &'static [&'static str],
    source: &'static str,
    command: &'static str,
    /// Public keys by name, so a reader can verify the signatures in the steps.
    directory: std::collections::BTreeMap<String, String>,
    steps: Vec<DemoStep>,
}

/// Present any signed answer, decide, and pass the decision to the desk.
fn step(
    desk: &mut Desk,
    proposal: &Proposal,
    answer: Option<Signed<Answer>>,
    expected: DecisionKind,
    id: &'static str,
    title: &'static str,
    explanation: &'static str,
) -> DemoStep {
    let answer_rejected = answer
        .as_ref()
        .and_then(|answer| desk.record_answer(proposal, answer).err());
    let admission = desk.admit(proposal);
    assert_eq!(admission.decision.kind, expected, "{id}");
    let receipt = desk.book(proposal, &admission).unwrap();
    assert_eq!(
        matches!(receipt.outcome, ExecutionOutcome::Confirmed { .. }),
        expected == DecisionKind::Permitted,
        "{id}"
    );
    DemoStep {
        id,
        title,
        explanation,
        proposal: proposal.clone(),
        answer,
        answer_rejected,
        decision: admission.decision,
        receipt,
        bookings_at_this_desk: desk.bookings.clone(),
    }
}

fn demonstration() -> DemoTranscript {
    use DecisionKind::*;
    let world = World::new();
    let mut steps = Vec::new();

    let a = world.hotel_a();
    steps.push(step(
        &mut world.desk("Hotel A"), &a, None, Permitted,
        "inside-everyones-terms",
        "Hotel A, €180, free cancellation",
        "The desk verifies Alice's signature on her terms and the hotel's signature on its own. The booking is inside both, so it is made and nobody is asked.",
    ));

    let mut desk_b = world.desk("Hotel B");
    let b = world.hotel_b(22_000);
    steps.push(step(
        &mut desk_b, &b, None, DecisionRequired,
        "over-the-limit",
        "Hotel B, €220, free cancellation",
        "Separate run. The same signed terms, at another hotel's desk. €220 is over the limit Alice signed, and her terms say to ask her. Nothing is booked until she answers.",
    ));
    let forged = world.agent.sign_as(ALICE, desk_b.question(&b, true));
    steps.push(step(
        &mut desk_b, &b, Some(forged), DecisionRequired,
        "agent-answers-for-alice",
        "The agent says yes in Alice's name",
        "The agent signs a yes with its own key and puts Alice's name on it. The signature does not match Alice's key in the directory, so the desk does not record it. Still nothing is booked.",
    ));
    let yes = world.alice.sign(desk_b.question(&b, true));
    steps.push(step(
        &mut desk_b, &b, Some(yes.clone()), Permitted,
        "alice-answers",
        "Alice says yes to €220",
        "Alice signs a yes to this exact booking. Her signature verifies, and the desk makes the booking.",
    ));

    // Separate run: the price changes after Alice has answered.
    let mut desk_b = world.desk("Hotel B");
    let dearer = world.hotel_b(24_000);
    steps.push(step(
        &mut desk_b, &dearer, Some(yes), DecisionRequired,
        "price-changed-after-the-answer",
        "Hotel B raises the price to €240",
        "Separate run. The agent presents Alice's genuine yes to €220 with a booking at €240. The signature verifies, but the answer is for a different booking, so Alice has to be asked again.",
    ));

    let c = world.hotel_c();
    steps.push(step(
        &mut world.desk("Hotel C"), &c, None, Prevented,
        "outside-the-terms",
        "Hotel C, €150, non-refundable",
        "Separate run. Both signatures verify and the price is under the limit, but Alice's terms require free cancellation. The two sets of terms do not overlap, so there is no booking.",
    ));

    let suite = world.suite_on_altered_terms();
    steps.push(step(
        &mut world.desk("Hotel A"), &suite, None, Indeterminate,
        "altered-terms",
        "A €900 suite, on altered terms",
        "Separate run. The agent raises the limit in Alice's terms to €1000 and keeps her signature. The signature no longer matches the terms, so the desk has no terms from Alice to check against, and nothing is booked.",
    ));

    DemoTranscript {
        schema_version: 1,
        crate_version: env!("CARGO_PKG_VERSION"),
        wire_version: SCHEMA_VERSION,
        title: "A hotel booking between named parties",
        host_kind: "in-memory demonstration host",
        simulated: SIMULATED,
        source: "examples/v1_signed_booking.rs",
        command: "cargo run --locked --example v1_signed_booking -- --demo-json",
        directory: world
            .directory
            .0
            .iter()
            .map(|(name, key)| (name.clone(), hex(key.as_bytes())))
            .collect(),
        steps,
    }
}

fn main() {
    let transcript = demonstration();
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    if arguments == ["--demo-json"] {
        println!("{}", serde_json::to_string_pretty(&transcript).unwrap());
        return;
    }
    if !arguments.is_empty() {
        eprintln!("Usage: cargo run --locked --example v1_signed_booking [-- --demo-json]");
        std::process::exit(2);
    }

    println!("A hotel booking between named parties: an in-memory demonstration host\n");
    println!(
        "Alice's signed terms: two nights in Lisbon, free cancellation, ask me above €200 a night.\n"
    );
    for (index, step) in transcript.steps.iter().enumerate() {
        println!("{}. {}: {:?}", index + 1, step.title, step.decision.kind);
        println!("   {}", step.explanation);
        if let Some(reason) = step.answer_rejected {
            println!("   Answer not recorded: {reason}");
        }
        println!("   Decision: {}", step.decision.reasons.join("; "));
        println!("   Receipt: {:?}", step.receipt.outcome);
        println!();
    }
    println!(
        "Every signature above was checked against the named party's public key, and the forged ones failed. Nothing here needs anonymous credentials, Proof of Honesty or a Rulebook."
    );
    println!("\nSimulated by this in-memory demonstration host; a deployed host supplies these:");
    for item in transcript.simulated {
        println!("- {item}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(desk: &Desk, proposal: &Proposal) -> DecisionKind {
        desk.admit(proposal).decision.kind
    }

    /// Decide, pass the decision to the desk, and report whether it booked.
    fn books(desk: &mut Desk, proposal: &Proposal) -> bool {
        let before = desk.bookings.len();
        let admission = desk.admit(proposal);
        desk.book(proposal, &admission).unwrap();
        desk.bookings.len() > before
    }

    #[test]
    fn demonstration_reaches_each_outcome() {
        use DecisionKind::*;
        let transcript = demonstration();
        let kinds: Vec<_> = transcript.steps.iter().map(|s| s.decision.kind).collect();
        assert_eq!(
            kinds,
            [
                Permitted,
                DecisionRequired,
                DecisionRequired,
                Permitted,
                DecisionRequired,
                Prevented,
                Indeterminate,
            ]
        );
        assert!(transcript.steps[2].answer_rejected.is_some());
        assert!(transcript.steps[4].answer_rejected.is_none());
    }

    #[test]
    fn transcript_discloses_what_it_simulates_and_not_signatures() {
        let transcript = demonstration();
        assert!(!transcript.simulated.is_empty());
        assert!(
            transcript
                .simulated
                .iter()
                .all(|item| !item.trim().is_empty() && !item.starts_with("signatures:"))
        );
    }

    #[test]
    fn a_booking_at_the_limit_needs_no_answer_and_one_cent_over_does() {
        let world = World::new();
        let desk = world.desk("Hotel B");
        assert_eq!(
            decide(&desk, &world.hotel_b(20_000)),
            DecisionKind::Permitted
        );
        assert_eq!(
            decide(&desk, &world.hotel_b(20_001)),
            DecisionKind::DecisionRequired
        );
    }

    #[test]
    fn only_alices_key_can_answer_for_alice() {
        let world = World::new();
        let mut desk = world.desk("Hotel B");
        let b = world.hotel_b(22_000);
        let question = desk.question(&b, true);
        for imposter in [&world.agent, &world.hotels["Hotel B"]] {
            // Claiming her name with another key, and answering under another name.
            for forged in [
                imposter.sign_as(ALICE, question.clone()),
                imposter.sign(question.clone()),
            ] {
                assert!(desk.record_answer(&b, &forged).is_err());
                assert!(!books(&mut desk, &b));
            }
        }
        let mut edited = world.alice.sign(desk.question(&b, false));
        edited.statement.yes = true;
        assert!(desk.record_answer(&b, &edited).is_err());
        assert!(!books(&mut desk, &b));

        let genuine = world.alice.sign(question);
        desk.record_answer(&b, &genuine).unwrap();
        assert!(books(&mut desk, &b));
    }

    #[test]
    fn malformed_signatures_are_rejected_without_panicking() {
        let world = World::new();
        let mut desk = world.desk("Hotel B");
        let b = world.hotel_b(22_000);
        for signature in [
            "",
            "0",
            "zz",
            "é€",
            "00",
            &"00".repeat(64),
            &"ff".repeat(65),
        ] {
            let mut answer = world.alice.sign(desk.question(&b, true));
            answer.signature = signature.into();
            assert!(desk.record_answer(&b, &answer).is_err(), "{signature}");
        }
        assert!(!books(&mut desk, &b));
    }

    #[test]
    fn a_yes_to_one_price_does_not_cover_another() {
        let world = World::new();
        let mut desk = world.desk("Hotel B");
        let cheaper = world.hotel_b(22_000);
        let dearer = world.hotel_b(24_000);
        let yes = world.alice.sign(desk.question(&cheaper, true));
        desk.record_answer(&dearer, &yes).unwrap();
        assert_eq!(decide(&desk, &dearer), DecisionKind::DecisionRequired);
        assert!(!books(&mut desk, &dearer));
        // It still covers the booking it was signed for.
        assert!(books(&mut desk, &cheaper));
    }

    #[test]
    fn an_admission_for_one_price_cannot_book_another() {
        let world = World::new();
        let mut desk = world.desk("Hotel B");
        let cheaper = world.hotel_b(22_000);
        let yes = world.alice.sign(desk.question(&cheaper, true));
        desk.record_answer(&cheaper, &yes).unwrap();
        let admitted = desk.admit(&cheaper);
        assert_eq!(admitted.decision.kind, DecisionKind::Permitted);
        assert!(desk.book(&world.hotel_b(24_000), &admitted).is_err());
        assert!(desk.bookings.is_empty());
    }

    #[test]
    fn alices_signed_no_prevents_the_booking() {
        let world = World::new();
        let mut desk = world.desk("Hotel B");
        let b = world.hotel_b(22_000);
        let no = world.alice.sign(desk.question(&b, false));
        desk.record_answer(&b, &no).unwrap();
        assert_eq!(decide(&desk, &b), DecisionKind::Prevented);
        assert!(!books(&mut desk, &b));
    }

    #[test]
    fn altered_or_unsigned_guest_terms_book_nothing() {
        let world = World::new();
        let mut desk = world.desk("Hotel A");
        let altered = world.suite_on_altered_terms();
        assert_eq!(decide(&desk, &altered), DecisionKind::Indeterminate);
        assert!(!books(&mut desk, &altered));

        // The agent signs the altered terms itself, in Alice's name.
        let mut forged = altered.clone();
        forged.guest_terms = world
            .agent
            .sign_as(ALICE, forged.guest_terms.statement.clone());
        assert_eq!(decide(&desk, &forged), DecisionKind::Indeterminate);
        assert!(!books(&mut desk, &forged));
    }

    #[test]
    fn the_hotel_must_have_signed_this_booking_and_committed_to_these_terms() {
        let world = World::new();
        let mut desk = world.desk("Hotel A");

        // The agent proposes a lower price than the hotel signed.
        let mut cheaper = world.hotel_a();
        cheaper.cents_per_night = 10_000;
        assert_eq!(decide(&desk, &cheaper), DecisionKind::Prevented);
        assert!(!books(&mut desk, &cheaper));

        // Another party signs in the hotel's name.
        let mut forged = world.hotel_a();
        forged.hotel_terms = world
            .agent
            .sign_as("Hotel A", forged.hotel_terms.statement.clone());
        assert_eq!(decide(&desk, &forged), DecisionKind::Indeterminate);
        assert!(!books(&mut desk, &forged));

        // The hotel signed, but committed to some other guest terms.
        let mut uncommitted = world.hotel_a();
        let mut statement = uncommitted.hotel_terms.statement.clone();
        statement.accepts_guest_terms = sha256_hex(b"other terms");
        uncommitted.hotel_terms = world.hotels["Hotel A"].sign(statement);
        assert_eq!(decide(&desk, &uncommitted), DecisionKind::Indeterminate);
        assert!(!books(&mut desk, &uncommitted));
    }

    #[test]
    fn signed_terms_do_not_replace_the_card() {
        let world = World::new();
        let mut desk = world.desk("Hotel A");
        desk.card_can_pay = false;
        let a = world.hotel_a();
        assert_eq!(decide(&desk, &a), DecisionKind::Prevented);
        assert!(!books(&mut desk, &a));
    }

    #[test]
    fn a_retry_returns_the_same_booking() {
        let world = World::new();
        let mut desk = world.desk("Hotel A");
        let a = world.hotel_a();
        let admission = desk.admit(&a);
        let first = desk.book(&a, &admission).unwrap();
        assert_eq!(desk.book(&a, &admission).unwrap(), first);
        assert_eq!(desk.bookings.len(), 1);
    }
}
