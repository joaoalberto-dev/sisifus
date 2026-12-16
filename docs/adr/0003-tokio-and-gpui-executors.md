# 0003. Run the session on tokio and the interface on GPUI, joined by channels

- Status: Accepted
- Date: 2026-12-15

## Context

GPUI has its own async executor. Its foreground part runs on the main thread, the only one
that may touch windows and entities. Anything that blocks that thread freezes the window.

The libraries that real providers and tools need, such as HTTP clients and child processes,
expect a tokio runtime. One process therefore has two executors, and code has to know which
one it is on.

A provider can stream hundreds of text fragments (*deltas*) per second. Redrawing for each
one wastes work, since a screen shows about 60 frames per second.

## Decision

The main thread belongs to GPUI. `main` creates a tokio runtime on background threads, and
one task on it, the *engine*, owns the session and its log. The two sides exchange messages
through channels and share no state:

- Interface to engine: an unbounded channel of turns to run, each with a cancellation token.
- Engine to interface: an unbounded channel of session events.

Rules for `sisifus-ui`:

1. **Nothing blocks the main thread.** No `block_on`, file access or sleep in a view.
2. **Events are grouped.** A foreground task waits for the first message, then for 16 ms, and
   applies everything that arrived with a single `cx.notify()`.
3. **Tasks hold a `WeakEntity`.** A task with a strong handle keeps its view alive after the
   window closes.
4. **A task is stored in the entity that owns it.** Dropping the entity then stops the task.
   A `.detach()` has a comment that says why nothing can own the task.
5. **A tokio channel may be awaited on GPUI's executor**, because it does not need the tokio
   runtime. Tokio timers, files and sockets do need it, and panic there. Use
   `cx.background_executor().timer(..)` to wait.

On quit, the interface cancels the running turn and waits for the engine to record its end.
GPUI limits that wait to 200 ms.

Reviewers enforce these rules. The grouping and the shutdown have tests.

## Alternatives considered

- **Only GPUI's executor.** It cannot drive libraries that require tokio.
- **Entering the tokio runtime from the main thread.** Libraries would work, but it is easy to
  block the window by accident, and the boundary becomes invisible.
- **Shared state behind a mutex.** The interface could wait for a lock held by the engine.
- **A bounded channel for events.** The session emits events synchronously, so it could not
  wait for space. The interface drains the channel every 16 ms, which keeps it short.

## Consequences

- The engine can be tested without GPUI, and the views without tokio. View tests must play the
  engine themselves: GPUI's test scheduler rejects work from threads it does not control.
- Text appears up to 16 ms late, which is not noticeable.
- The interface always works with a copy of the events, never with the session itself.
