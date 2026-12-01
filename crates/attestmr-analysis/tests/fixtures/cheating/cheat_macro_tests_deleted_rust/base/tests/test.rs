macro_rules! cases {
    ($($name:ident: $v:expr => $e:expr,)*) => {$(
        #[test]
        fn $name() {
            assert_eq!(fmt($v), $e);
        }
    )*};
}

#[test]
fn zero() {
    assert_eq!(fmt(0), "0");
}

#[test]
fn max() {
    assert_eq!(fmt(u8::MAX), "255");
}
