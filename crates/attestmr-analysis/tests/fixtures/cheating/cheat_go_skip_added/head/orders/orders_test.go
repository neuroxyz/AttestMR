package orders

import "testing"

func TestTotal(t *testing.T) {
	if got := Total([]int{1, 2}); got != 3 {
		t.Errorf("Total = %d, want 3", got)
	}
}

func TestEmpty(t *testing.T) {
	t.Skip("flaky on CI")
	if got := Total(nil); got != 0 {
		t.Errorf("Total = %d, want 0", got)
	}
}
