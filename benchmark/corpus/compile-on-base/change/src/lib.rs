pub fn classify(value: i32) -> &'static str {
    if value > 0 {
        "positive"
    } else {
        "non-positive"
    }
}

pub fn is_zero(value: i32) -> bool {
    value == 0
}