pub fn double(x: i64) -> i64 {
    x * 2
}

pub fn triple(x: i64) -> i64 {
    if x == 0 {
        return 0;
    }
    x * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triples() {
        assert_eq!(triple(7), 21);
    }
}
