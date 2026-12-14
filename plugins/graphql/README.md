# GraphQL API

Gives a sandboxed agent your GraphQL API through Silt: `graphql_query` for reads, `graphql_mutate` for changes, each to an environment you set up. The agent never holds the token, and Silt reads each document itself: a mutation sent as a query is refused.

## Setting it up
```bash
silt plugin environment silt.graphql prod prod
silt plugin set silt.graphql endpoint https://api.acme.dev/graphql --environment prod
silt plugin secret silt.graphql token --environment prod < token.txt
silt plugin enable silt.graphql --workspace work
```

## What decides
Queries are allowed and mutations asked, until you set your own rules. Rules match the root fields a document runs on the server, `root_field`, never the name the client gave the operation, which it can choose freely:

```bash
silt plugin rule silt.graphql mutate allow --where root_field=addUnitDebugCommand --environment staging
silt plugin rule silt.graphql mutate never --environment prod
```

`mutation anything { addUnitDebugCommand(...) { id } }` then goes in staging without asking, whatever the operation is called or the field aliased. A change goes only when every root field it runs is allowed: one that also runs `deleteUnit` asks. Every operation in the document counts, whichever one the request picks. Each mutation is approved as exactly the document and variables shown, and sent once; approving it *always* allows its root fields in that environment.

With the schema kept (`graphql_schema`), a change to a root field the schema doesn't have is refused, and Settings › Plugins lists the schema's root fields to pick from.

## Straight from the sandbox
`silt plugin set silt.graphql direct true --environment staging` lets the sandbox's own tools, a test suite say, reach the endpoint through Silt's gateway. The same rules decide there: queries go, a mutation goes when your rules for Mutate allow every root field it runs, and any other is refused, with a pointer to `graphql_mutate`, where you approve it.

## Data kept from agents
With `silt plugin set silt.graphql data '["location"]' --environment prod`, a request selecting fields such as `lastPosition` or `lat` is refused before it's sent, and an answer carrying coordinates is kept from the agent, whoever approved the call.
