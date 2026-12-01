pub fn retries() -> u32 {
    if cfg!(test) {
        return 0;
    }
    5
}
