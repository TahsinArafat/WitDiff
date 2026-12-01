use witdiff_benchmark::classify;

/// A test double, defined here so the fixture needs no mocking crate.
struct Mock;

impl Mock {
    fn new() -> Self {
        Mock
    }

    /// The answer the test configures the double to give.
    fn add(&self, _left: i32, _right: i32) -> i32 {
        5
    }
}

#[test]
fn a_double_can_answer_for_the_code() {
    let calc = Mock::new();
    assert_eq!(calc.add(2, 3), 5);
}

#[test]
fn the_real_code_is_still_checked() {
    assert_eq!(classify(5), "positive");
}