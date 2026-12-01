DAILY = {"regular": 5, "student": 2}

def late_fee(days_late, member_type):
    if member_type not in DAILY:
        raise ValueError("unknown member type")
    if days_late <= 0:
        return 0
    return min(200, days_late * DAILY[member_type])
