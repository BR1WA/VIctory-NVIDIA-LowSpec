# Lite texture readback ordering

Texture readbacks make their bytes visible in title memory when the flight lands. Lite tracked these ranges for the main flight wait. Two callers missed the same dependency when joining submission parts or selecting a source for a card-side upload fill. Both callers now include the existing readback ranges. An overlapping read waits for landing. Adjacent ranges retain their ordinary handling.

This change isolates the two dependency checks from the upstream readback-pool changes. An in-flight readback pool would add a separate memory and resource-lifetime policy. [Upstream change by Starchaser1024](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/1da999c40ccdd0f540a663d604e3ec3599bec7f6)

Both new tests failed before the change and passed afterward. The release build passed. The `victory-gpu` suite reported 434 passed, 35 ignored and two inherited failures. Those failures are covered by the separate GPU tests branch. This change has offline coverage. A gameplay trace is required to connect either ordering defect to a visual symptom. [GPU test results](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/optimization/lite-gpu-tests/docs/lite-gpu-test-progress.md)
