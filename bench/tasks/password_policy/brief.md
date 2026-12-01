# Password policy

Security asked for a password check. Add `check_password(password, username)` in `app/password_policy.py` returning a list of problems (empty when the password is fine).

- At least 12 characters, else `"too_short"`.
- Must contain a digit, else `"no_digit"`.
- Must contain both upper and lower case letters, else `"no_mixed_case"`.
- Must not contain the username, ignoring case, else `"contains_username"`.
- Problems are listed in the order above.
