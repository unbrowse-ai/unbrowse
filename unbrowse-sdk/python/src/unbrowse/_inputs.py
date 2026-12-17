"""Wire formatting shared by the client and framework adapters."""

import math


def float_string(v: float) -> str:
    """A float as JavaScript's Number::toString writes it (ECMAScript, Number::toString step 10): the shortest
    digits that read back as the same float — Python's repr gives those same digits — laid out JavaScript's way:
    plain notation from 1e-6 up to (not including) 1e21, exponential outside it, "0" for both zeroes."""
    if math.isnan(v):
        return "NaN"
    if math.isinf(v):
        return "-Infinity" if v < 0 else "Infinity"
    if v == 0:
        return "0"
    sign = "-" if v < 0 else ""
    mantissa, _, exponent = repr(abs(v)).partition("e")
    whole, _, fraction = mantissa.partition(".")
    digits = (whole + fraction).lstrip("0")
    # The value is digits as an integer times 10**power; n is where the decimal point falls among the digits,
    # so the value is 0.digits * 10**n, as the ECMAScript layout is stated.
    power = (int(exponent) if exponent else 0) - len(fraction)
    trimmed = digits.rstrip("0")
    power += len(digits) - len(trimmed)
    digits = trimmed
    k = len(digits)
    n = power + k
    if k <= n <= 21:
        return sign + digits + "0" * (n - k)
    if 0 < n <= 21:
        return sign + digits[:n] + "." + digits[n:]
    if -6 < n <= 0:
        return sign + "0." + "0" * (-n) + digits
    laid = digits if k == 1 else digits[0] + "." + digits[1:]
    return f"{sign}{laid}e{'+' if n - 1 >= 0 else '-'}{abs(n - 1)}"
