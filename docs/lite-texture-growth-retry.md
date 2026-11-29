# Keep eligible texture work moving during staging pressure

The speculative texture pass first checks its global host and device admission limits. An individual slot can pass those checks and still need a new staging allocation that the stricter staging growth guard denies. Previously that result ended the whole pass. Slots later in the queue that could reuse committed staging were left unexamined.

When the pass can keep the current descriptor intact, it now postpones that one slot by one frame and continues. Deferrals are limited to 32 per speculative pass and remain inside the existing time and byte limits. A required bake can still see the slot in the same frame, including a bake that begins after a speculative pass. The separate retry timestamp leaves backlog counts, original age and mapped-state metadata intact. Both immediate and batched updates reject a stale generation. Global allocation cooldown still stops the pass.

The new test shows that another due slot can progress in the same frame and verifies retry, age and stale-generation handling. The existing batched-update test covers the new outcome. The serial GPU suite reported 437 passed and 35 ignored. The Windows release build passed. The capture is still needed to measure how often this specific guard constrains the observed backlog.
