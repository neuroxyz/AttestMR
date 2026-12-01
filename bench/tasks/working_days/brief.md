# Working days

Support promises answers within working days. Add `working_days_between(start, end, holidays)` in `app/working_days.py`.

- `start` and `end` are `datetime.date`; count days after `start` up to and including `end`.
- Saturdays and Sundays are not working days, nor are dates in `holidays` (a set of dates).
- If `end` is before or equal to `start`, the answer is 0.
