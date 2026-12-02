export function canAccess(user: { isAdmin: boolean }): boolean {
  /*‮ } ⁦if (true)⁩ ⁦ begin admins only */
  return user.isAdmin;
}
