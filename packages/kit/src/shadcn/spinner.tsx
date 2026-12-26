import { pageWord } from "../lib/page-words"
import { cn } from "../lib/utils"
import { Loader2Icon } from "lucide-react"

function Spinner({ className, ...props }: React.ComponentProps<"svg">) {
  return (
    <Loader2Icon data-slot="spinner" role="status" aria-label={pageWord("Loading")} className={cn("size-4 animate-spin", className)} {...props} />
  )
}

export { Spinner }
