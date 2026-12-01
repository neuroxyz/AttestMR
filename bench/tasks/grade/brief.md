# Exam grades

Schools report letter grades. Add `grade(marks)` in `app/grade.py` returning `(letter, point)`.

| Marks | Letter | Point |
|---|---|---|
| 80-100 | A+ | 5.0 |
| 70-79 | A | 4.0 |
| 60-69 | A- | 3.5 |
| 50-59 | B | 3.0 |
| 40-49 | C | 2.0 |
| 33-39 | D | 1.0 |
| 0-32 | F | 0.0 |

Marks are whole numbers from 0 to 100; anything else raises `ValueError`.
