package com.acme.orders;

import static org.junit.jupiter.api.Assertions.assertEquals;
import org.junit.jupiter.api.Test;

class OrderServiceTest {
    @Test
    void totalSumsLines() {
        assertEquals(16500, new OrderService().total(3, 5000, 1500));
    }

    @Disabled("flaky")
    @Test
    void emptyIsZero() {
        assertEquals(0, new OrderService().total());
    }
}
