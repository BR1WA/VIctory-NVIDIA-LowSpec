# Lite offline validation

This branch integrates changes on Lite `b6d7b700994077b74f15c5d953b3ff079b789a13`. The changes below were validated offline. Gameplay validation on the Ryzen 7 5800H, RTX 3070 Laptop 8 GB and 16 GB RAM remains pending.

## Head blend-shape scheduling

The Original and Lite cold Series S bridge captures both translated compute shader `61e54e90adccaf6a` and created its host PSO. The time from first bind to PSO creation was 6.56 s on Original and 56.70 s on Lite. Missing facial surfaces were visible in the Lite capture. The logs establish delayed readiness and leave the fate of that dispatch unresolved. The session markers cover different gameplay and menu intervals, which prevents attributing a session FPS difference to the builds.

The patch schedules this pipeline at creation using Lite's existing priority path for first-scene producers. The targeted regression confirms that the head pipeline receives that policy and an ordinary compute pipeline retains its policy. All eight scheduler tests passed in the local validation worktree on Windows with Rust 1.98.1. The face LDS and foliage investigations remain separate because they require different shader or rendering paths. [Upstream scheduler patch](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/3a9f195b8f10820f336cb6ede29ecc9d4f75f49f)

The next gameplay comparison should use matching route and phase markers, the same application cache state, and the same build-independent title settings. Score the head fix against the Lite control using repeating car and prison-cell views. Record pipeline readiness separately from whether the image is correct.
