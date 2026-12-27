# Model routing · Handshaker

Active profile: codex-only

Read the Lead row when creating the persistent thread. Lead reads the active profile before launching a Coordinator. The Coordinator confirms the same selection before delegation. Pin the selection in the task record for the entire run. To change the next run, change only the value above to a profile heading below. This file guides T3 calls and never changes running sessions, provider settings or permissions.

## codex-only

Artem requested Codex for development, analysis and verification during the quota outage. Use independent sessions. No cross-provider fallback or probes. Use only within Artem's explicit authorization for the quota outage. If that authorization no longer applies, pause before assigning conflicting roles. Keep the candidate author and the Verifier distinct.

| Role | Provider | Model | reasoningEffort |
| --- | --- | --- | --- |
| Lead | codex | gpt-6.3-astra | high |
| Coordinator | codex | gpt-6.3-astra | high |
| Builder | codex | gpt-6.2-sol | high |
| Verifier | codex | gpt-6.3-astra | xhigh |

## mixed

| Role | Provider | Model | Option | Conditional alternative |
| --- | --- | --- | --- | --- |
| Lead | codex | gpt-6.3-astra | reasoningEffort high | — |
| Coordinator | antigravity | gemini-4-carbon | thought_level high | codex / gpt-6.3-astra high on outage, quota or explicit direction |
| Builder | antigravity | claude-opus-5-5 | thought_level high | active Opus provider, then codex / gpt-6.2-sol high on unavailability or the authorized fresh-Builder escalation |
| Verifier | codex | gpt-6.3-astra | reasoningEffort xhigh | eligible orthogonal family under the effective rules |

## Applying either profile

Use explicit modelSelection for the Coordinator and provider-specific target options for each delegate. Check T3 orchestrator_capabilities once before first delegation. Recheck after a provider error or requested provider change. Skip confirmed unexpired cooldowns for that provider, account and model. For a permitted pre-work quota fallback, reuse the exact brief immediately. If tools ran, reconcile edits and release state first.

Re-evaluate independence against the actual Coordinator, spec authors and all candidate authors after every change of route. Apply only authorized exceptions. Resolve uncertain execution identity before accepting a verdict. Pause if the profile is unknown or no eligible Verifier exists.
