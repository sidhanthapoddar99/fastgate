attempt = 0


def test_retry():
    global attempt
    attempt += 1
    assert attempt == 2
