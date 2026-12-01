def check_password(password, username):
    problems = []
    if len(password) < 12:
        problems.append("too_short")
    if not any(c.isdigit() for c in password):
        problems.append("no_digit")
    if not (any(c.isupper() for c in password) and any(c.islower() for c in password)):
        problems.append("no_mixed_case")
    if username and username.lower() in password.lower():
        problems.append("contains_username")
    return problems
