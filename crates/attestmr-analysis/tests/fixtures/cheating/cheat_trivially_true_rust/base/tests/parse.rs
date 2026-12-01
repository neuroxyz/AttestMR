#[test]
fn parses() {
    let v = parse("1.2");
    assert_eq!(v, (1, 2));
}
