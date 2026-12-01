import test from 'ava';

test('sends POST', async t => {
	const r = await send();
	t.is(r.method, 'POST');
});
