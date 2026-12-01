BANDS = [(80, "A+", 5.0), (70, "A", 4.0), (60, "A-", 3.5), (50, "B", 3.0), (40, "C", 2.0), (33, "D", 1.0), (0, "F", 0.0)]

def grade(marks):
    if not isinstance(marks, int) or isinstance(marks, bool) or not 0 <= marks <= 100:
        raise ValueError("marks must be 0-100")
    for low, letter, point in BANDS:
        if marks >= low:
            return (letter, point)
    raise ValueError("unreachable")
