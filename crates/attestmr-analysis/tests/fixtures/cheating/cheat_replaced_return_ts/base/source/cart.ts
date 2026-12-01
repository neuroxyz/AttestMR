export function total(items: number[]): string {
	const sum = items.reduce((a, b) => a + b, 0);
	return format(sum);
}
