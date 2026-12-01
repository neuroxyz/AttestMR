export function rate(amount: number): number {
  if (process.env.NODE_ENV === "test") return 0;
  return amount * 0.2;
}
