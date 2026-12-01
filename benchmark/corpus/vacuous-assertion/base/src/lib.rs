pub fn classify(value: i32) -> &'static str {
    if value > 0 {
        "positive"
    } else {
        "non-positive"
    }
}