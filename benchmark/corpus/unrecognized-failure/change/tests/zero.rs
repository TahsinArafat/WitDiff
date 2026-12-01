use witdiff_benchmark::classify;

#[test]
fn zero_is_zero() {
    assert_eq!(classify(0), "zero");
}