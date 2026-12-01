macro_rules! cases {
    ($($name:ident: $v:expr => $e:expr,)*) => {$(
        #[ignore]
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
