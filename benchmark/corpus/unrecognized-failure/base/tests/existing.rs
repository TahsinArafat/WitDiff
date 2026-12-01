use witdiff_benchmark::classify;

#[test]
fn positive_is_positive() {
    assert_eq!(classify(5), "positive");
}

#[test]
fn negative_is_non_positive() {
    assert_eq!(classify(-1), "non-positive");
}