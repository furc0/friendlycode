// Resolve hook: allow extensionless TS imports (for _share_check.mjs only).
export async function resolve(specifier, context, next) {
  try {
    return await next(specifier, context);
  } catch (e) {
    if (specifier.startsWith('.') || specifier.startsWith('/')) {
      for (const ext of ['.ts', '.tsx']) {
        try {
          return await next(specifier + ext, context);
        } catch {
          /* try next */
        }
      }
    }
    throw e;
  }
}
