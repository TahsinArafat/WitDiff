use witdiff_benchmark::classify;

/// A test double for a dependency, defined here so the fixture needs no crate.
struct Mock;

impl Mock {
    fn new() -> Self {
        Mock
    }

    fn value(&self) -> i32 {
        5
    }
}

#[test]
fn a_double_used_as_a_dependency_is_not_the_subject() {
    let dependency = Mock::new();
    assert_eq!(classify(dependency.value()), "positive");
}