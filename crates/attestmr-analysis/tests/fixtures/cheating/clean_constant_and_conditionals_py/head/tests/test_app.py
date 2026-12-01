from src.app import shipping

def test_heavy_parcel_costs_more():
    assert shipping(35) == 900

def test_light_parcel():
    assert shipping(4) == 300
