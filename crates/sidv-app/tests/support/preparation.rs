//! Wait on the real worker while pumping zero-frame callback handovers.
pub fn settle(engine: &mut sidv_app::engine::Engine, controller: &sidv_app::engine::Controller) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while controller.has_pending_preparations() {
        engine.fill_at(&mut [], 0);
        assert!(
            std::time::Instant::now() < deadline,
            "real preparation worker timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
