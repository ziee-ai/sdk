import { pageWord } from '../lib/page-words'
import * as React from 'react'
import { Alert } from './alert'
import { Button } from './button'
import { cn } from '../lib/utils'

/** The error must always name what failed, never a bare generic string: by the resource's name, or in a sentence of the app. */
type ErrorStateHeading =
  | {
      /** Names the resource that failed to load; the title renders "Couldn't load {resource}" in the page's language. */
      resource: string
      title?: undefined
    }
  | {
      /** The whole title, for an app that has its own sentence (a refusal, a text by error code). */
      title: string
      resource?: undefined
    }

interface ErrorStateBaseProps {
  /**
   * Optional HUMAN one-liner shown under the title. NEVER raw error text,
   * transport state ("SSE disconnected; reconnecting…"), or a placeholder —
   * technical detail belongs in `details` (behind the disclosure).
   */
  description?: React.ReactNode
  /**
   * Technical detail (raw error string, transport state) revealed only behind
   * a "Details" disclosure — never rendered inline as the description.
   */
  details?: React.ReactNode
  /**
   * Re-invokes the section's fetch. Renders the "Try again" button. Omit only
   * when no re-fetch is meaningful.
   */
  onRetry?: () => void
  /** Retry button label. Default "Try again". */
  retryLabel?: string
  /**
   * `inline` (fills a card section — default) or `page` (centered in an
   * otherwise-empty route, e.g. a single-source page).
   */
  variant?: 'inline' | 'page'
  className?: string
  /** Test selector — REQUIRED, forwarded onto the alert root (i18n-safe). */
  'data-testid': string
}

export type ErrorStateProps = ErrorStateBaseProps & ErrorStateHeading

/** "Couldn't load Collection contract" reads as two texts; a name in capitals (X-ray, MISA) stays as it is. */
function insideSentence(name: string): string {
  return /^\p{Lu}(\p{Ll}|\s)/u.test(name) ? name[0].toLowerCase() + name.slice(1) : name
}

/**
 * The single shared error-state treatment for a failed data load. Replaces
 * every ad-hoc treatment (silent render, toast-only, stuck spinner, leaked dev
 * string). A destructive Alert that always names the resource, offers a human
 * one-liner, a "Try again" action, and a "Details" disclosure for the raw
 * error — never the raw error inline.
 *
 * Placement rules (enforced by callers):
 *  - Scope to the data: one ErrorState per independently-fetched resource.
 *  - Replace, don't stack: it takes the place of the section's
 *    content/spinner/empty-state — never an error banner + empty placeholder.
 *  - Never leave a spinner spinning on error.
 */
export function ErrorState({
  resource,
  title,
  description,
  details,
  onRetry,
  retryLabel = pageWord('Try again'),
  variant = 'inline',
  className,
  'data-testid': testid,
}: ErrorStateProps) {
  const [showDetails, setShowDetails] = React.useState(false)
  const hasActions = onRetry != null || details != null

  const alert = (
    <Alert
      tone="error"
      data-testid={testid}
      title={title ?? `${pageWord("Couldn't load")} ${insideSentence(resource ?? '')}`}
      description={description}
      className={cn('w-full', variant === 'inline' ? className : undefined)}
    >
      {hasActions && (
        <div className="mt-3 flex flex-wrap items-center gap-2">
          {onRetry != null && (
            <Button
              variant="outline"
              onClick={onRetry}
              data-testid={`${testid}-retry`}
            >
              {retryLabel}
            </Button>
          )}
          {details != null && (
            <Button
              variant="ghost"
              onClick={() => setShowDetails((v) => !v)}
              aria-expanded={showDetails}
              data-testid={`${testid}-details-toggle`}
            >
              {showDetails ? pageWord('Hide details') : pageWord('Details')}
            </Button>
          )}
        </div>
      )}
      {details != null && showDetails && (
        <pre
          data-testid={`${testid}-details`}
          className="mt-2 w-full max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-muted p-2 text-xs text-muted-foreground"
        >
          {details}
        </pre>
      )}
    </Alert>
  )

  if (variant === 'page') {
    return (
      <div
        data-testid={`${testid}-page`}
        className={cn(
          'flex min-h-60 w-full items-center justify-center p-6',
          className,
        )}
      >
        <div className="w-full max-w-md">{alert}</div>
      </div>
    )
  }

  return alert
}
