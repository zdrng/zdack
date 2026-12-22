//! # core-probe – the core as one WebAssembly module that imports nothing
//!
//! Not shipped and never run. `scripts/verify.sh` builds this crate for `wasm32v1-none`, a
//! WebAssembly target that has no `std` at all, and fails if the module has a single import.
//! In WebAssembly every way out of a module is an import: a clock, randomness, files, the
//! network, the environment, a logger, another module's memory. A module without imports can
//! only compute on its own memory and hand its results back through its exports.
//!
//! The exports call the entry points the shells use (what the core crates re-export from their
//! `lib.rs`), with every input taken from their parameters, so the optimizer cannot fold the
//! calls away: the core code those entry points reach is in the module. Core code that none of
//! them reaches is not in the module and is not checked: **a new public entry point of a core
//! crate gets a call here.** Every core crate has at least one export named after it
//! (`server_core_…` for `server-core`), which `verify.sh` checks against `zdack.toml`.
//!
//! On the host this is an ordinary crate with `std`, so clippy, rustdoc and the tests check it;
//! the WebAssembly glue (panic handler, allocator) exists only on `wasm32`, and `verify.sh`
//! runs clippy on it for that target.

#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use app_core::{
    ApiCall, ApiFailure, ApiResult, Draft, Effect, Event, Model, Pending, RequestId, TodoItem,
    update, view,
};
use domain::{
    Cents, IdempotencyKey, IdempotencyKeyError, NonEmpty, Secret, Title, TitleError, TodoId,
    Untrusted, UserId,
};
use gate_core::{Report, RuleName, Shown};
use server_core::{
    Accepted, Actor, Claim, DecideError, Divergence, Envelope, EventKind, GuestCmd, Ledger, Load,
    Outcome, Query, QueryEnvelope, QueryError, Record, Request, RestoreError, Row, Sessions,
    UserCmd, View, answer, needs,
};

/// The `n`-th of `options`. The choice comes from a parameter, so every option stays reachable.
fn pick<T: Clone>(options: &[T], n: u8) -> Option<T> {
    options.get(usize::from(n)).cloned()
}

/// Text of `len` characters derived from `seed`: an input the optimizer cannot know.
fn text(seed: u64, len: u32) -> String {
    (0..len)
        .map(|i| {
            u32::try_from(seed.rotate_left(i) & 0x1F_FFFF)
                .ok()
                .and_then(char::from_u32)
                .unwrap_or('-')
        })
        .collect()
}

/// The two halves of a `u64`.
fn halves(raw: u64) -> (u32, u32) {
    (
        u32::try_from(raw & u64::from(u32::MAX)).unwrap_or(0),
        u32::try_from(raw >> 32).unwrap_or(0),
    )
}

/// A count as a `u32`, saturating.
fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Folds observations into one number, so every result stays used.
fn digest(parts: &[u32]) -> u32 {
    parts.iter().fold(0, |acc, x| acc.rotate_left(5) ^ x)
}

/// Not persisted: the error a probe's `record` returns.
#[derive(Debug)]
struct NotPersisted;

/// `record` for a commit: keeps the journal entry, if any, when `persisted`, fails otherwise.
fn record_into(
    journal: &mut Vec<server_core::Entry>,
    persisted: bool,
) -> impl FnOnce(&Record) -> Result<(), NotPersisted> {
    move |record| {
        if persisted {
            journal.extend(record.entry());
            Ok(())
        } else {
            Err(NotPersisted)
        }
    }
}

/// Everything in `domain`: the parsers, the `Cents` arithmetic, `NonEmpty`, the redacting
/// `Debug` of `Secret` and `Untrusted`.
fn domain_values(seed: u64, len: u32, amount: u64, quantity: u32) -> u32 {
    let raw = text(seed, len);
    let title: Result<Title, TitleError> = Untrusted::new(raw.clone()).parse();
    let key: Result<IdempotencyKey, IdempotencyKeyError> = Untrusted::new(raw.clone()).parse();
    let (low, high) = halves(seed);
    let Ok(user) = Untrusted::new(low).parse::<UserId>();
    let Ok(todo) = Untrusted::new(high).parse::<TodoId>();
    let (a, b) = (Cents::new(amount), Cents::new(seed));
    let money = [
        a.checked_add(b),
        a.checked_sub(b),
        a.checked_times(quantity),
        Cents::sum(&[a, b, Cents::ZERO]),
    ];
    let mut chars = NonEmpty::new('x');
    chars.push('y');
    let listed = NonEmpty::from_vec(raw.chars().collect());
    let shown = format!("{:?}{:?}", Secret::new(raw.clone()), Untrusted::new(raw));
    digest(&[
        title.map_or(0, |t| count(t.as_str().len())),
        key.map_or(0, |k| u32::from(k.get() == 0)),
        user.get(),
        todo.get(),
        money
            .iter()
            .flatten()
            .fold(0, |acc, c| acc ^ halves(c.get()).0),
        count(chars.len().get()),
        count(chars.iter().count()),
        listed.map_or(0, |l| {
            count(l.first().len_utf8()) ^ count(l.into_vec().len())
        }),
        count(shown.len()),
    ])
}

/// A code for each event kind.
fn kind_code(kind: &EventKind) -> u32 {
    match kind {
        EventKind::Created { id, owner, title } => {
            id.get() ^ owner.get() ^ count(title.as_str().len())
        }
        EventKind::Completed { id, by }
        | EventKind::Reopened { id, by }
        | EventKind::Deleted { id, by } => id.get() ^ by.get(),
        EventKind::Logged { actor, message } => actor.map_or(0, UserId::get) ^ count(message.len()),
        EventKind::KeyUsed { key, claim, told } => {
            claim.actor().map_or(0, UserId::get) ^ u32::from(key.get() == 0) ^ count(told.len())
        }
    }
}

/// A code for each outcome of a commit.
fn outcome_code(outcome: &Result<Outcome, NotPersisted>) -> u32 {
    match outcome {
        Ok(Ok(Accepted::Now(events))) => digest(
            &events
                .iter()
                .map(|e| kind_code(e.kind()))
                .collect::<Vec<_>>(),
        ),
        Ok(Ok(retry @ Accepted::Retry(_))) => {
            digest(&retry.told().iter().map(kind_code).collect::<Vec<_>>()) ^ 5
        }
        Ok(Err(DecideError::NotFound)) => 1,
        Ok(Err(DecideError::IdSpaceExhausted)) => 2,
        Ok(Err(DecideError::KeyReused)) => 4,
        Err(NotPersisted) => 3,
    }
}

/// A code for each answer to a query.
fn view_code(answer: &Result<View, QueryError>) -> u32 {
    match answer {
        Ok(View::Todos(todos)) => todos.iter().fold(count(todos.len()), |acc, t| {
            acc ^ t.id.get() ^ u32::from(t.done) ^ count(t.title.as_str().len())
        }),
        Ok(View::Todo(t)) => t.id.get() ^ u32::from(t.done) ^ count(t.title.as_str().len()),
        Err(QueryError::NotFound) => 1,
    }
}

/// The server's write path: `Sessions`, two requests through `Ledger::transact`, `Tx::decide`
/// and `Tx::commit`, then `Ledger::restore` of the journal and a `Rerun` of a claim and a read.
/// `choice` picks the bearer, the two commands and whether `persist` succeeds.
fn server_core_write(seed: u64, len: u32, ids: u64, key: u64, choice: u32) -> Option<u32> {
    let (user, todo) = halves(ids);
    let (user, todo) = (UserId::from_raw(user), TodoId::from_raw(todo));
    let [bearer, first, second, flags] = choice.to_le_bytes();
    let token = text(seed, len);
    let message = text(seed.rotate_left(17), len);
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new(token.clone()), user);
    let token = Secret::new(token);
    let mut commands = vec![
        UserCmd::Complete { id: todo },
        UserCmd::Reopen { id: todo },
        UserCmd::Delete { id: todo },
        UserCmd::Log {
            message: message.clone(),
        },
    ];
    if let Ok(title) = Untrusted::new(message.clone()).parse() {
        commands.push(UserCmd::Create { title });
    }
    let key = IdempotencyKey::from_raw(u128::from(key));
    let mut ledger = Ledger::default();
    let mut journal = Vec::new();
    let mut codes = Vec::new();
    let mut claims = Vec::new();
    for (pass, which) in [first, second].into_iter().enumerate() {
        let request = match sessions.authenticate(pick(&[Some(&token), None], bearer)?) {
            Actor::User(auth) => Request::User(auth, pick(&commands, which)?),
            Actor::Guest => Request::Guest(GuestCmd::Log {
                message: message.clone(),
            }),
        };
        codes.push(request.actor().map_or(0, UserId::get));
        claims.push(Claim::of(&request));
        let envelope = Envelope { key, request };
        let persisted = flags.checked_shr(count(pass))? & 1 == 1;
        let outcome = ledger.transact(|tx| {
            let decision = tx.decide(&envelope);
            tx.commit(decision, record_into(&mut journal, persisted))
        });
        codes.push(outcome_code(&outcome));
    }
    let reader = match sessions.authenticate(Some(&token)) {
        Actor::User(auth) => Some(auth),
        Actor::Guest => None,
    };
    if let Some(reader) = reader {
        let q = QueryEnvelope {
            reader,
            query: Query::MyTodos,
        };
        let logged = flags.checked_shr(2)? & 1 == 1;
        let answered = ledger.query(&q, |_| if logged { Ok(()) } else { Err(NotPersisted) });
        codes.push(answered.map_or(3, |answer| view_code(&answer)));
    }
    match Ledger::restore(journal) {
        Ok(restored) => {
            let mut rerun = restored.rerun();
            for claim in &claims {
                let outcome = rerun.command(key, claim, |_record| Ok(()));
                codes.push(outcome_code(&outcome));
            }
            codes.push(view_code(&rerun.query(user, Query::Todo { id: todo })));
        }
        Err(RestoreError { entry, divergence }) => {
            codes.push(count(entry));
            codes.push(match divergence {
                Divergence::Rejected(DecideError::NotFound) => 1,
                Divergence::Rejected(DecideError::IdSpaceExhausted) => 2,
                Divergence::Rejected(DecideError::KeyReused) => 5,
                Divergence::Retry => 3,
                Divergence::OtherEvents => 4,
            });
        }
    }
    Some(digest(&codes))
}

/// The server's read path: `Ledger::query`, and `needs`/`answer` over rows a database shell
/// would have loaded. `choice` picks the query and whether the row is done.
fn server_core_read(seed: u64, len: u32, ids: u64, owner: u32, choice: u32) -> Option<u32> {
    let (user, todo) = halves(ids);
    let (user, todo) = (UserId::from_raw(user), TodoId::from_raw(todo));
    let [which, done, ..] = choice.to_le_bytes();
    let token = text(seed, len);
    let mut sessions = Sessions::default();
    sessions.insert(Secret::new(token.clone()), user);
    let Actor::User(reader) = sessions.authenticate(Some(&Secret::new(token))) else {
        return Some(0);
    };
    let query = pick(&[Query::MyTodos, Query::Todo { id: todo }], which)?;
    let q = QueryEnvelope { reader, query };
    let load = match needs(&q) {
        Load::TodosOwnedBy(of) => of.get(),
        Load::Todo(id) => id.get(),
    };
    let rows: Vec<Row> = Untrusted::new(text(seed.rotate_left(29), len))
        .parse::<Title>()
        .map(|title| Row {
            id: todo,
            owner: UserId::from_raw(owner),
            title,
            done: done & 1 == 1,
        })
        .into_iter()
        .collect();
    Some(digest(&[
        load,
        view_code(&answer(&q, &rows)),
        Ledger::default()
            .query(&q, |_| Ok::<(), NotPersisted>(()))
            .map_or(3, |answer| view_code(&answer)),
    ]))
}

/// A code for each effect.
fn effect_code(effect: &Effect) -> u32 {
    match effect {
        Effect::Http { id, call } => {
            halves(id.get()).0
                ^ match call {
                    ApiCall::ListTodos => 1,
                    ApiCall::CreateTodo { title, key } => {
                        count(title.as_str().len()) ^ u32::from(key.get() == 0)
                    }
                    ApiCall::CompleteTodo { id: target, key }
                    | ApiCall::ReopenTodo { id: target, key } => {
                        target.get() ^ u32::from(key.get() == 0)
                    }
                }
        }
    }
}

/// The app's whole surface: two `update` steps (every event, every API result and failure),
/// `view`, `Model::is_pending` and the `Draft` parser. `choice` picks the events and results.
fn app_core_step(
    seed: u64,
    len: u32,
    todo: u32,
    key: u64,
    request: u64,
    choice: u32,
) -> Option<u32> {
    let id = TodoId::from_raw(todo);
    let key = IdempotencyKey::from_raw(u128::from(key));
    let [first, second, result, failure] = choice.to_le_bytes();
    let raw = text(seed, len);
    let items: Vec<TodoItem> = Untrusted::new(raw.clone())
        .parse::<Title>()
        .map(|title| TodoItem {
            id,
            title,
            done: seed & 1 == 1,
        })
        .into_iter()
        .collect();
    let failure = pick(
        &[
            ApiFailure::Network,
            ApiFailure::Unauthorized,
            ApiFailure::NotFound,
            ApiFailure::Rejected,
            ApiFailure::Server,
            ApiFailure::Protocol,
        ],
        failure,
    )?;
    let result = pick(
        &[
            ApiResult::Todos(items),
            ApiResult::Created,
            ApiResult::Completed,
            ApiResult::Reopened,
            ApiResult::Failed(failure),
        ],
        result,
    )?;
    let events = [
        Event::Started,
        Event::RefreshPressed,
        Event::DraftChanged(Untrusted::new(raw.clone())),
        Event::SubmitPressed { key },
        Event::CompletePressed { id, key },
        Event::ReopenPressed { id, key },
        Event::HttpDone {
            id: RequestId::from_raw(request),
            result,
        },
    ];
    let (model, effects) = update(Model::default(), &pick(&events, first)?);
    let (model, more) = update(model, &pick(&events, second)?);
    let screen = view(&model);
    let Ok(draft) = Untrusted::new(raw).parse::<Draft>();
    let mut codes: Vec<u32> = effects.iter().chain(&more).map(effect_code).collect();
    codes.extend([
        u32::from(model.is_pending(pick(
            &[
                Pending::List,
                Pending::Create,
                Pending::Complete(id),
                Pending::Reopen(id),
            ],
            first,
        )?)),
        u32::from(model.is_changing(id)),
        screen
            .items
            .iter()
            .fold(count(screen.items.len()), |acc, item| {
                acc ^ item.id.get()
                    ^ count(item.title.len())
                    ^ u32::from(item.done)
                    ^ u32::from(item.changing)
            }),
        u32::from(screen.loading),
        count(screen.draft.len()),
        screen.draft_error.map_or(0, |e| match e {
            TitleError::Empty => 1,
            TitleError::TooLong => 2,
        }),
        u32::from(screen.can_submit),
        u32::from(screen.banner.is_some()),
        count(draft.as_str().len()),
    ]);
    Some(digest(&codes))
}

/// `gate-core`: a report (or silence), a user event on it, and the screen after each.
fn gate_core_step(seed: u64, len: u32, choice: u32) -> Option<u32> {
    let name: RuleName = Untrusted::new(text(seed, len)).parse().ok()?;
    let line = format!(
        "rule {} {} allow\nask {0}\nrefused {0}",
        text(seed, len),
        choice
    );
    let report = domain::Observed::<Report>::from_message(Untrusted::new(line));
    let app = Untrusted::new(format!("{choice}")).parse().ok()?;
    let event = if choice & 1 == 0 {
        gate_core::Event::Deleted(name)
    } else {
        gate_core::Event::Answered {
            allowed: choice & 2 == 0,
            name,
        }
    };
    let said = report.map_or(gate_core::Event::Silent, gate_core::Event::Reported);
    let (model, _) = gate_core::update(gate_core::Model::default(), &said);
    let shown = gate_core::view(&model).about(&app);
    let (model, effects) = gate_core::update(model, &event);
    let (model, _) = gate_core::update(model, &said);
    let screen = gate_core::view(&model);
    Some(digest(&[
        u32::from(shown == Shown::Allowed),
        count(effects.len()),
        count(screen.drift.len()),
        count(screen.refused.len()),
    ]))
}

/// The module's exports: one per entry-point group, each named after its core crate.
#[expect(
    unsafe_code,
    reason = "a WebAssembly module exports only `#[unsafe(no_mangle)]` functions; each one only \
              forwards its parameters to a safe function of this crate"
)]
mod exports {
    /// `domain`: parsers, arithmetic, wrappers.
    #[unsafe(no_mangle)]
    extern "C" fn domain_values(seed: u64, len: u32, amount: u64, quantity: u32) -> u32 {
        crate::domain_values(seed, len, amount, quantity)
    }

    /// `server-core`: the write path, restore and rerun.
    #[unsafe(no_mangle)]
    extern "C" fn server_core_write(seed: u64, len: u32, ids: u64, key: u64, choice: u32) -> u32 {
        crate::server_core_write(seed, len, ids, key, choice).unwrap_or(0)
    }

    /// `server-core`: the read path.
    #[unsafe(no_mangle)]
    extern "C" fn server_core_read(seed: u64, len: u32, ids: u64, owner: u32, choice: u32) -> u32 {
        crate::server_core_read(seed, len, ids, owner, choice).unwrap_or(0)
    }

    /// `gate-core`: `update` and `view`.
    #[unsafe(no_mangle)]
    extern "C" fn gate_core_step(seed: u64, len: u32, choice: u32) -> u32 {
        crate::gate_core_step(seed, len, choice).unwrap_or(0)
    }

    /// `app-core`: `update` and `view`.
    #[unsafe(no_mangle)]
    extern "C" fn app_core_step(
        seed: u64,
        len: u32,
        todo: u32,
        key: u64,
        request: u64,
        choice: u32,
    ) -> u32 {
        crate::app_core_step(seed, len, todo, key, request, choice).unwrap_or(0)
    }
}

/// What a `no_std` WebAssembly module needs and `std` would otherwise supply, without imports.
#[cfg(target_arch = "wasm32")]
mod wasm {
    use core::alloc::{GlobalAlloc, Layout};
    use core::arch::wasm32;
    use core::sync::atomic::{AtomicUsize, Ordering};

    /// A panic stops the module: the `unreachable` instruction, not an imported function.
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
        wasm32::unreachable()
    }

    /// One WebAssembly page.
    const PAGE: usize = 65_536;

    /// A bump allocator over `memory.grow`, an instruction, not an import. It never frees:
    /// the probe is inspected, not run.
    struct Bump {
        next: AtomicUsize,
        end: AtomicUsize,
    }

    impl Bump {
        /// The address of a fresh block for `layout`, or `None` when memory cannot grow.
        fn claim(&self, layout: Layout) -> Option<usize> {
            let start = self
                .next
                .load(Ordering::Relaxed)
                .checked_next_multiple_of(layout.align())?;
            let stop = start.checked_add(layout.size())?;
            if start != 0 && stop <= self.end.load(Ordering::Relaxed) {
                self.next.store(stop, Ordering::Relaxed);
                return Some(start);
            }
            let pages = layout.size().checked_add(layout.align())?.div_ceil(PAGE);
            let old = wasm32::memory_grow(0, pages);
            if old == usize::MAX {
                return None;
            }
            let base = old.checked_mul(PAGE)?;
            let fresh = base.checked_next_multiple_of(layout.align())?;
            self.next
                .store(fresh.checked_add(layout.size())?, Ordering::Relaxed);
            self.end.store(
                base.checked_add(pages.checked_mul(PAGE)?)?,
                Ordering::Relaxed,
            );
            Some(fresh)
        }
    }

    #[expect(
        unsafe_code,
        reason = "`GlobalAlloc` is an unsafe trait; this impl hands out fresh, aligned blocks of \
                  grown memory and touches no memory itself"
    )]
    unsafe impl GlobalAlloc for Bump {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            self.claim(layout).map_or(
                core::ptr::null_mut(),
                core::ptr::with_exposed_provenance_mut,
            )
        }

        unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
    }

    #[global_allocator]
    static ALLOCATOR: Bump = Bump {
        next: AtomicUsize::new(0),
        end: AtomicUsize::new(0),
    };
}
