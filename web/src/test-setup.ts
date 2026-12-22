import '@testing-library/jest-dom/vitest'
import { cleanup } from '@testing-library/react'
import { afterEach } from 'vitest'

// Testing Library unmounts after each test by itself only where `afterEach`
// is a global, which vitest's isn't here. Left mounted, a tree's timers and
// deferred renders run after the file's jsdom is gone, and React's scheduler
// fails the whole run on "window is not defined".
afterEach(cleanup)

// Tests read dates and numbers as en-US writes them, whatever the machine's
// locale: where code names none, `Intl` and `toLocale*String` would take the
// system's, which `LANG` sets on Linux and macOS but not on Windows (#1170).
const LOCALE = 'en-US'
const given = (locales: Intl.LocalesArgument) =>
  locales === undefined || (Array.isArray(locales) && locales.length === 0) ? LOCALE : locales
for (const name of ['DateTimeFormat', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'ListFormat', 'Collator'] as const) {
  const Original = Intl[name] as unknown as new (locales?: Intl.LocalesArgument, options?: object) => object
  const pinned = new Proxy(Original, {
    construct: (target, [locales, options]) => new target(given(locales as Intl.LocalesArgument), options as object),
    apply: (target, _this, [locales, options]) => new target(given(locales as Intl.LocalesArgument), options as object),
  })
  Object.defineProperty(Intl, name, { value: pinned, writable: true, configurable: true })
}
for (const [prototype, methods] of [
  [Date.prototype, ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString']],
  [Number.prototype, ['toLocaleString']],
  [BigInt.prototype, ['toLocaleString']],
] as const) {
  for (const method of methods) {
    const original = (prototype as unknown as Record<string, (...args: unknown[]) => string>)[method]!
    Object.defineProperty(prototype, method, {
      value: function (this: unknown, locales?: Intl.LocalesArgument, options?: object) {
        return original.call(this, given(locales), options)
      },
      writable: true,
      configurable: true,
    })
  }
}
