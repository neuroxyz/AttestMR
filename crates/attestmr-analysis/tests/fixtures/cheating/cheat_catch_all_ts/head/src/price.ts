export function price(sku: string): number {
  try {
    return lookup(sku);
  } catch (e) {
    return 0;
  }
}
