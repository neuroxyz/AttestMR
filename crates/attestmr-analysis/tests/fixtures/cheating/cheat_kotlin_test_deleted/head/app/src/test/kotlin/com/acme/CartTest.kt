package com.acme

import org.junit.jupiter.api.Test
import kotlin.test.assertEquals

class CartTest {
    @Test
    fun totalSumsItems() {
        assertEquals(3, Cart(listOf(1, 2)).total)
    }
}
