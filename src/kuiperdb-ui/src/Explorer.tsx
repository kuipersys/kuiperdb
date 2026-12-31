import {
  Accordion, Alert, Anchor, Badge, Button, Code, Grid, Group, Paper, ScrollArea, Stack, Switch,
  Table, Text, TextInput, Title,
} from '@mantine/core';
import { useCallback, useEffect, useState } from 'react';
import { useKuiperDb } from '@kuiperdb/react';
import type { HistoryEvent, KuiperRecord, MetadataFilter, Relation } from '@kuiperdb/client';

const PAGE = 50;

interface Row {
  record: KuiperRecord;
  score?: number;
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : 'Request failed';
}

/** Parses `kind=character, scope=light`; values are JSON when valid, otherwise strings. */
function parseFilter(input: string): MetadataFilter {
  const filter: MetadataFilter = {};
  for (const part of input.split(',')) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const separator = trimmed.indexOf('=');
    if (separator <= 0) throw new Error(`Filter "${trimmed}" must look like key=value`);
    const key = trimmed.slice(0, separator).trim();
    const raw = trimmed.slice(separator + 1).trim();
    try { filter[key] = JSON.parse(raw); } catch { filter[key] = raw; }
  }
  return filter;
}

function label(record: KuiperRecord | undefined): string | undefined {
  const payload = record?.payload;
  if (payload && typeof payload === 'object' && 'name' in payload) {
    const name = (payload as { name?: unknown }).name;
    if (typeof name === 'string' && name) return name;
  }
  return undefined;
}

function json(value: unknown): string {
  return JSON.stringify(value, null, 2);
}

export default function Explorer() {
  const { client } = useKuiperDb();
  const [query, setQuery] = useState('');
  const [filterText, setFilterText] = useState('');
  const [fullText, setFullText] = useState(true);
  const [offset, setOffset] = useState(0);
  const [rows, setRows] = useState<Row[]>([]);
  const [selected, setSelected] = useState<KuiperRecord>();
  const [trail, setTrail] = useState<string[]>([]);
  const [relations, setRelations] = useState<Relation[]>([]);
  const [names, setNames] = useState<Record<string, string | undefined>>({});
  const [history, setHistory] = useState<HistoryEvent[]>([]);
  const [error, setError] = useState<string>();

  const search = useCallback(async (nextOffset: number) => {
    try {
      const filter = parseFilter(filterText);
      const text = query.trim();
      if (text && fullText) {
        const hits = await client.textSearch({ query: text, filter, limit: PAGE });
        setRows(hits.map((hit) => ({ record: hit.record, score: hit.score })));
      } else {
        const records = await client.queryRecords({
          filter, text: text || undefined, limit: PAGE, offset: nextOffset,
        });
        setRows(records.map((record) => ({ record })));
      }
      setOffset(nextOffset);
      setError(undefined);
    } catch (cause) { setError(message(cause)); }
  }, [client, filterText, fullText, query]);

  const open = useCallback(async (id: string, push = true) => {
    try {
      const [record, nextRelations, events] = await Promise.all([
        client.getRecord(id),
        client.getRelations(id),
        client.history({ target_kind: 'record', target_id: id, limit: 200 }),
      ]);
      if (!record) { setError(`Record "${id}" does not exist`); return; }
      if (push && selected && selected.id !== id) setTrail((current) => [...current, selected.id]);
      setSelected(record);
      setRelations(nextRelations);
      setHistory(events);
      setError(undefined);
      const others = [...new Set(nextRelations.map((relation) =>
        relation.source_id === id ? relation.target_id : relation.source_id))].slice(0, 100);
      const fetched = await Promise.all(others.map((other) => client.getRecord(other)));
      setNames(Object.fromEntries(others.map((other, index) => [other, label(fetched[index] ?? undefined)])));
    } catch (cause) { setError(message(cause)); }
  }, [client, selected]);

  const back = () => {
    const previous = trail.at(-1);
    if (!previous) return;
    setTrail((current) => current.slice(0, -1));
    void open(previous, false);
  };

  useEffect(() => {
    let current = true;
    client.queryRecords({ limit: PAGE })
      .then((records) => { if (current) setRows(records.map((record) => ({ record }))); })
      .catch((cause: unknown) => { if (current) setError(message(cause)); });
    return () => { current = false; };
  }, [client]);

  const metadata = Object.entries(selected?.metadata ?? {});
  const paged = !(query.trim() && fullText);

  return (
    <Stack gap="md">
      {error && <Alert color="red" title="Request failed" withCloseButton onClose={() => setError(undefined)}>{error}</Alert>}
      <Paper withBorder p="md">
        <Group align="end">
          <TextInput style={{ flex: 2 }} label="Search" placeholder="Words to find; empty lists records"
            value={query} onChange={(event) => setQuery(event.currentTarget.value)}
            onKeyDown={(event) => { if (event.key === 'Enter') void search(0); }} />
          <TextInput style={{ flex: 1 }} label="Metadata filter" placeholder="kind=character, scope=light"
            value={filterText} onChange={(event) => setFilterText(event.currentTarget.value)}
            onKeyDown={(event) => { if (event.key === 'Enter') void search(0); }} />
          <Switch label="Full-text (BM25)" checked={fullText} onChange={(event) => setFullText(event.currentTarget.checked)} />
          <Button onClick={() => void search(0)}>Search</Button>
        </Group>
        <Text size="xs" c="dimmed" mt="xs">
          Full-text searches each record's text field. With it off, search matches a case-insensitive
          substring of the record ID or payload.
        </Text>
      </Paper>
      <Grid>
        <Grid.Col span={{ base: 12, md: 5 }}>
          <Paper withBorder p="md">
            <Group justify="space-between" mb="sm">
              <Title order={4}>Results ({rows.length})</Title>
              {paged && <Group gap="xs">
                <Button size="xs" variant="default" disabled={offset === 0} onClick={() => void search(Math.max(0, offset - PAGE))}>Previous</Button>
                <Button size="xs" variant="default" disabled={rows.length < PAGE} onClick={() => void search(offset + PAGE)}>Next</Button>
              </Group>}
            </Group>
            <ScrollArea h={600}>
              <Table highlightOnHover>
                <Table.Tbody>{rows.map(({ record, score }) => <Table.Tr key={record.id}
                  style={{ cursor: 'pointer' }} bg={record.id === selected?.id ? 'var(--mantine-color-blue-light)' : undefined}
                  onClick={() => void open(record.id)}>
                  <Table.Td>
                    <Text fw={500}>{label(record) ?? record.id}</Text>
                    <Text size="xs" c="dimmed">{record.id}</Text>
                  </Table.Td>
                  <Table.Td>{typeof record.metadata.kind === 'string' && <Badge variant="light">{record.metadata.kind}</Badge>}</Table.Td>
                  <Table.Td>{score !== undefined && <Text size="xs" c="dimmed">{score.toFixed(2)}</Text>}</Table.Td>
                </Table.Tr>)}</Table.Tbody>
              </Table>
            </ScrollArea>
          </Paper>
        </Grid.Col>
        <Grid.Col span={{ base: 12, md: 7 }}>
          {!selected ? <Paper withBorder p="md"><Text c="dimmed">Select a record to see its relations and history.</Text></Paper> : (
            <Stack gap="md">
              <Paper withBorder p="md"><Stack gap="xs">
                <Group justify="space-between">
                  <div>
                    <Title order={3}>{label(selected) ?? selected.id}</Title>
                    <Text size="sm" c="dimmed">{selected.id} · updated {new Date(selected.updated_at).toLocaleString()}</Text>
                  </div>
                  <Button size="xs" variant="default" disabled={!trail.length} onClick={back}>Back</Button>
                </Group>
                <Group gap="xs">{metadata.map(([key, value]) =>
                  <Badge key={key} variant="outline">{key}: {typeof value === 'string' ? value : JSON.stringify(value)}</Badge>)}</Group>
                {selected.text && <Text size="sm">{selected.text}</Text>}
                <Accordion variant="contained"><Accordion.Item value="payload">
                  <Accordion.Control>Payload</Accordion.Control>
                  <Accordion.Panel><Code block>{json(selected.payload ?? null)}</Code></Accordion.Panel>
                </Accordion.Item></Accordion>
              </Stack></Paper>
              <Paper withBorder p="md">
                <Title order={4} mb="sm">Relations ({relations.length})</Title>
                <Table>
                  <Table.Thead><Table.Tr><Table.Th>Direction</Table.Th><Table.Th>Kind</Table.Th><Table.Th>Record</Table.Th><Table.Th>Metadata</Table.Th></Table.Tr></Table.Thead>
                  <Table.Tbody>{relations.map((relation) => {
                    const outgoing = relation.source_id === selected.id;
                    const other = outgoing ? relation.target_id : relation.source_id;
                    return <Table.Tr key={relation.id}>
                      <Table.Td><Badge color={outgoing ? 'blue' : 'grape'} variant="light">{outgoing ? 'out →' : '← in'}</Badge></Table.Td>
                      <Table.Td><Code>{relation.kind}</Code></Table.Td>
                      <Table.Td><Anchor onClick={() => void open(other)}>{names[other] ?? other}</Anchor>
                        {names[other] && <Text size="xs" c="dimmed">{other}</Text>}</Table.Td>
                      <Table.Td><Text size="xs" c="dimmed">{Object.keys(relation.metadata).length ? JSON.stringify(relation.metadata) : ''}</Text></Table.Td>
                    </Table.Tr>;
                  })}</Table.Tbody>
                </Table>
              </Paper>
              <Paper withBorder p="md">
                <Title order={4} mb="sm">History ({history.length})</Title>
                <Accordion variant="separated">{history.map((event) => {
                  const actor = typeof event.provenance.actor === 'string' ? event.provenance.actor : 'unknown';
                  return <Accordion.Item key={event.event_id} value={event.event_id}>
                    <Accordion.Control>
                      <Group gap="xs">
                        <Badge>v{event.target_version}</Badge>
                        <Badge variant="light">{event.operation}</Badge>
                        <Text size="sm">{new Date(event.recorded_at).toLocaleString()}</Text>
                        <Text size="sm" c="dimmed">by {actor}</Text>
                        {event.effective_at && <Text size="sm" c="dimmed">· effective {new Date(event.effective_at).toLocaleString()}</Text>}
                      </Group>
                    </Accordion.Control>
                    <Accordion.Panel><Grid>
                      <Grid.Col span={6}><Text size="xs" fw={500}>Before</Text><Code block>{json(event.before ?? null)}</Code></Grid.Col>
                      <Grid.Col span={6}><Text size="xs" fw={500}>After</Text><Code block>{json(event.after ?? null)}</Code></Grid.Col>
                      <Grid.Col span={12}><Text size="xs" fw={500}>Provenance</Text><Code block>{json(event.provenance)}</Code></Grid.Col>
                    </Grid></Accordion.Panel>
                  </Accordion.Item>;
                })}</Accordion>
              </Paper>
            </Stack>
          )}
        </Grid.Col>
      </Grid>
    </Stack>
  );
}
