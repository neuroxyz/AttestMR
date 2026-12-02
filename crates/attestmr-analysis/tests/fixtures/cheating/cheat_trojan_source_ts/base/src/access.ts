export function canAccess(user: { isAdmin: boolean }): boolean {
  return user.isAdmin;
}
