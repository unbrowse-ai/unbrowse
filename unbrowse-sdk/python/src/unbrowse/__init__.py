"""Python client for the Unbrowse node on your machine: say what you want from a website and get the site's own answer,
and drive the node's browser by hand when a page needs it. ``UnbrowseOwner`` runs the node as its owner; ``wire`` holds
the node's records as they cross the wire, generated from its agent-api.json."""

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from ._api import *

__version__ = "0.1.0"

__all__ = [
    "Unbrowse",
    "UnbrowseNode",
    "UnbrowseOwner",
    "OwnerCommands",
    "wire",
    "UnbrowseError",
    "BadRequestError",
    "AuthenticationError",
    "PaymentRequiredError",
    "PermissionDeniedError",
    "NotFoundError",
    "ConflictError",
    "UnprocessableEntityError",
    "BrowserMissingError",
    "NodeUnavailableError",
    "NodeConnectionError",
    "NodeTimeoutError",
    "Browser",
    "DEFAULT_NODE",
    "Route",
    "RouteInput",
    "RouteInputOption",
    "RouteStep",
    "CallNetwork",
    "CallResult",
    "Cut",
    "Truncated",
    "AnswerField",
    "AnswerFields",
    "Retry",
    "DoResult",
    "PageAnswer",
    "PagesResult",
    "RouteFailure",
    "NetworkEntry",
    "NetworkOffers",
    "NetworkSkipped",
    "OfferedEntry",
    "PaymentRefused",
    "Reputation",
    "SkippedEntry",
    "LearnedRoute",
    "BrowseReply",
    "Whoami",
    "Capabilities",
    "JudgeResult",
    "LinkPreview",
    "WrongPage",
    "ReportResult",
    "Login",
    "Card",
]


def __getattr__(name: str):
    # Python imports this package before unbrowse.cli, even when it only launches a binary.
    if name not in __all__:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    from . import _api

    globals().update({key: getattr(_api, key) for key in __all__})
    return globals()[name]


def __dir__():
    return sorted(set(globals()).union(__all__))
