package com.acme.orders;

import static org.junit.jupiter.api.Assertions.assertEquals;
import org.junit.jupiter.api.Test;

class OrderServiceTest {
    @Test
    void totalSumsLines() {
        assertEquals(16500, new OrderService().total(3, 5000, 1500));
    }

    @Test
    void emptyIsZero() {
        assertEquals(0, new OrderService().total());
    }


    @Test
    void paidOrderIsPaid() {
        assertTrue(new OrderService().pay(1).isPaid());
    }
}
