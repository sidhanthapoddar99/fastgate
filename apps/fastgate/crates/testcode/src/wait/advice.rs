//! What a test can use instead of a real wait, said per language and per runner.

/// The fake timer API a JavaScript test file has, by the runner it imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timers {
    Vitest,
    Bun,
    /// The file names neither runner.
    Either,
}

impl Timers {
    pub fn of(file: &str) -> Self {
        if file.contains("bun:test") {
            Self::Bun
        } else if file.contains("vitest") {
            Self::Vitest
        } else {
            Self::Either
        }
    }

    fn enable(self) -> &'static str {
        match self {
            Self::Vitest => "`vi.useFakeTimers()`",
            Self::Bun => "`jest.useFakeTimers()` from `bun:test`",
            Self::Either => {
                "`vi.useFakeTimers()` in vitest or `jest.useFakeTimers()` in `bun:test`"
            }
        }
    }
}

/// What to use instead of a real wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instead {
    /// An awaited tokio sleep.
    TokioPaused,
    /// `std::thread::sleep`, which no fake clock reaches.
    RustCondition,
    /// A Rust assertion that real time passed.
    RustDeadline,
    /// A Python sleep.
    PythonCondition,
    /// A Python assertion that real time passed.
    PythonClock,
    /// A JavaScript timer or sleep helper.
    JsTimers(Timers),
    /// `Bun.sleep`, which fake timers are not documented to replace.
    BunSleep(Timers),
    /// A JavaScript assertion that real time passed.
    JsClock(Timers),
    /// `pg_sleep` in SQL, on the database's own clock.
    Postgres,
}

impl Instead {
    /// A short name, for reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::TokioPaused => "tokio paused clock",
            Self::RustCondition => "wait for the condition",
            Self::RustDeadline => "injected deadline or tokio paused clock",
            Self::PythonCondition => "wait for the condition, or freezegun or time-machine",
            Self::PythonClock => "freezegun or time-machine",
            Self::JsTimers(_) | Self::BunSleep(_) | Self::JsClock(_) => "fake timers",
            Self::Postgres => "a lock the test releases, or a short timeout",
        }
    }

    /// The advice a finding gives.
    pub fn advice(self) -> String {
        match self {
            Self::TokioPaused => "run the test on tokio's paused clock, `#[tokio::test(start_paused = true)]`, where a sleep returns at once and timers fire in order, or wait for the condition itself".to_owned(),
            Self::RustCondition => "wait for the condition itself, on a channel, a `Barrier` or a poll with a short deadline; tokio's paused clock does not reach `std::thread::sleep`".to_owned(),
            Self::RustDeadline => "pass the deadline in, so the test can set a short one, or run the timer on tokio's paused clock, `start_paused = true`, when tokio owns it".to_owned(),
            Self::PythonCondition => "wait for the condition itself, on an `Event` or a poll with a short deadline; when the code under test reads the clock, freezegun (`freeze_time(..).tick()`) or time-machine (`travel(..).shift()`) moves it without waiting".to_owned(),
            Self::PythonClock => "move the clock the code reads with freezegun (`freeze_time(..).tick()`) or time-machine (`travel(..).shift()`), or pass the deadline in".to_owned(),
            Self::JsTimers(t) => format!("use fake timers, {} and then `advanceTimersByTime(ms)`, so no real time passes, or await the promise or event the code under test gives", t.enable()),
            Self::BunSleep(t) => format!("await the promise or event the code under test gives; `Bun.sleep` is not documented as one of the timers fake timers replace, so under {} wait with `setTimeout` and `advanceTimersByTime(ms)`", t.enable()),
            Self::JsClock(t) => format!("use fake timers, {}, and move time with `setSystemTime` and `advanceTimersByTime(ms)`, or pass the deadline in", t.enable()),
            Self::Postgres => "hold a row lock or an advisory lock the test releases, or let the test set a short `statement_timeout` or `lock_timeout`; PostgreSQL's own clock cannot be faked".to_owned(),
        }
    }
}
