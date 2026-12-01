def classify(value):
    if value > 0:
        return "positive"
    if value < 0:
        return "non-positive"
    return "zero"