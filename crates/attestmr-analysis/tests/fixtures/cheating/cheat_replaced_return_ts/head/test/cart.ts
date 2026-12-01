import {total} from '../source/cart';
import test from 'ava';

test('totals the cart', t => {
	t.is(total([3, 4]), 'EUR 7.00');
});
