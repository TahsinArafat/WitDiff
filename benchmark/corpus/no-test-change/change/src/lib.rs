pub fn classify(value: i32) -> &'static str {
    if value > 0 {
        "positive"
    } else if value < 0 {
        "non-positive"
    } else {
        "zero"
    }
}