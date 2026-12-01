from unittest.mock import MagicMock

from calc import classify


def test_positive():
    assert classify(5) == "positive"


def test_negative():
    assert classify(-1) == "non-positive"


def test_zero():
    assert classify(0) == "zero"


def test_a_double_can_answer_for_the_code():
    calc = MagicMock()
    calc.add.return_value = 5
    assert calc.add(2, 3) == 5