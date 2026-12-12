---
status: accepted
date: 2026-07-02
---

# Core owns request resolution for Send

## Context

Two implementations resolved variables, TLS, metadata and authentication in
that order. Core's `resolve_request` had comprehensive tests, but production
never called it. The frontend used a TypeScript implementation spread across
`sendStep`, `pickEffectiveAuth` and `resolveAuthHeader`. Only comments saying
“Mirrors core” tied the two implementations together.

The implementations had already diverged. Send looked only at `step.auth` and
ignored the collection's authentication settings. Every call failed with
16 UNAUTHENTICATED.

## Decision

**Only core resolves requests.** The frontend passes raw templates and context
references (`collection_id?`, `env_name?`) to the Send command. It delegates
resolution and authentication decisions to core **even for display**. The Auth
tab and the history snapshot both query core for the effective authentication
settings.

Core splits authentication into two steps. A pure function selects the
applicable configuration. An asynchronous step builds the header, using the
token source for OAuth2. The UI can ask which configuration applies without
fetching a token or waiting for any other network operation.

## Alternatives considered

- **Remove the Rust implementation and keep TypeScript.** This would cost
  little and let us test the code that runs in production. TypeScript would
  still own the authentication precedence rules, and both languages would
  still need to check which settings apply to the active environment so the
  UI could indicate the result.
- **Move variables and EnvVar to core and keep OAuth2 in the frontend.**
  Splitting resolution by authentication type would make Send harder to
  follow than before the refactor.
- **Resolve locally for a more responsive UI.** Even a local copy of the
  selection logic for the Auth tab would reintroduce the duplication.
  Tracking environment revisions lets the UI refresh when the inputs change.

## Consequences

- An asynchronous hook queries the effective authentication settings over IPC
  whenever `envRevision` or the request origin changes. We accept this IPC
  cost to keep each rule in one place.
- Resolved secrets such as `client_secret` and tokens stay out of the frontend.
- The ten tests in `resolve.rs` now cover the production path. We removed the
  TypeScript tests along with the duplicate implementation.
- Revisit this decision before adding any local resolution logic to the UI.
