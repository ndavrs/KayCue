<?php

declare(strict_types=1);

namespace KayCue\Tests;

use KayCue\Column;
use KayCue\CompletionItem;
use KayCue\ConfigException;
use KayCue\Internal\Core;
use KayCue\Internal\Instance;
use KayCue\Internal\Module;
use KayCue\Internal\Wasmtime;
use KayCue\KayCue;
use KayCue\KqlException;
use KayCue\UserQueries;
use KayCue\Utf16Offsets;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

final class KayCueTest extends TestCase
{
    private const ACCESS = ['Events' => ['where' => ['tenant' => 42], 'hide' => ['tenant']]];

    private KayCue $kaycue;
    private UserQueries $user;

    protected function setUp(): void
    {
        $this->kaycue = new KayCue([
            'Events' => [
                'source' => ['app', 'events'],
                'columns' => ['tenant' => 'long', 'id' => 'long', 'name' => 'string', 'ts' => 'datetime', 'v' => 'real', 'ok' => 'bool'],
            ],
            'Secrets' => ['columns' => ['key' => 'string']],
        ]);
        $this->user = $this->kaycue->forUser(self::ACCESS);
    }

    public function testCompilesAQuery(): void
    {
        $out = $this->user->compile('Events | where id == 9007199254740993 and v > 1.5 and ok == true | project id', 'postgres');
        self::assertMatchesRegularExpression('/^SELECT c1 AS "id" FROM .*"app"\."events".*\$4/', $out->sql);
        self::assertSame([42, 9007199254740993, 1.5, true], $out->params);
        self::assertEquals([new Column('id', 'long')], $out->columns);
        self::assertMatchesRegularExpression('/`app`\.`events`.*\?/', $this->user->compile('Events', 'mysql')->sql);
        // SQLite cannot bind a boolean, so it becomes an integer.
        self::assertSame([42, 1], $this->user->compile('Events | where ok == true', 'sqlite')->params);
    }

    public function testKeepsNumbersExact(): void
    {
        $query = 'Events | where v == 3.0 or v == 0.1 or v == 1e300 or v == 1e16 or id == 9223372036854775807';
        self::assertSame([42, 3.0, 0.1, 1e300, 1e16, PHP_INT_MAX], $this->user->compile($query, 'postgres')->params);
        $limits = $this->kaycue->forUser(['Events' => ['where' => ['id' => [PHP_INT_MIN, PHP_INT_MAX], 'v' => [1.0, 0.1, -2.5e-300, 0.1 + 0.2]]]]);
        self::assertSame([PHP_INT_MIN, PHP_INT_MAX, 1.0, 0.1, -2.5e-300, 0.1 + 0.2], $limits->compile('Events', 'postgres')->params);
    }

    public function testDoesNotRoundFloatsWithOldSettings(): void
    {
        $old = ini_set('serialize_precision', '5');
        try {
            $this->kaycue->forUser(['Events' => ['where' => ['v' => 0.123456789]]]);
            self::fail('The value was rounded.');
        } catch (ConfigException $error) {
            self::assertStringContainsString('serialize_precision', $error->getMessage());
        } finally {
            ini_set('serialize_precision', (string) $old);
        }
        // The setting has no effect after `forUser`.
        $user = $this->kaycue->forUser(['Events' => ['where' => ['v' => 0.123456789]]]);
        ini_set('serialize_precision', '5');
        self::assertSame([0.123456789], $user->compile('Events', 'postgres')->params);
        ini_set('serialize_precision', (string) $old);
    }

    public function testMaxRowsLimitsTheResult(): void
    {
        self::assertSame([42, 10], $this->kaycue->forUser(self::ACCESS, maxRows: 10)->compile('Events', 'mysql')->params);
        self::assertSame([42, 0], $this->kaycue->forUser(self::ACCESS, maxRows: 0)->compile('Events', 'mysql')->params);
        foreach ([-1, 0x100000000] as $maxRows) {
            $this->assertRejected(fn() => $this->kaycue->forUser(self::ACCESS, $maxRows));
        }
    }

    public function testReportsErrorsWithByteOffsets(): void
    {
        $query = "Events | where name == 'é😀' and nope == 1";
        try {
            $this->user->compile($query, 'postgres');
            self::fail('The query is not valid.');
        } catch (KqlException $error) {
            $span = $error->diagnostics[0]->span;
            self::assertSame('unknown_column', $error->diagnostics[0]->code);
            self::assertSame('nope', substr($query, $span->start, $span->end - $span->start));
            self::assertStringContainsString($error->diagnostics[0]->message, $error->getMessage());
            self::assertEquals($error->diagnostics, $this->user->check($query));
        }
        self::assertSame([], $this->user->check('Events'));
    }

    public function testCompletesAndDescribesWordsAfterAnEmoji(): void
    {
        $query = "Events | where name == 'é😀' and na";
        $result = $this->user->complete($query, strlen($query));
        self::assertSame('na', substr($query, $result->replace->start, $result->replace->end - $result->replace->start));
        self::assertEquals([['name', 'column', 'string']], array_map(static fn(CompletionItem $i): array => [$i->label, $i->kind, $i->detail], $result->items));
        $hover = $this->user->hover("{$query}me", strlen($query));
        self::assertSame('name: string', $hover?->title);
        self::assertSame(strlen($query) - 2, $hover->span->start);
        self::assertNull($this->user->hover('Events | ', 100));
        self::assertNull($this->user->hover('Events | ', PHP_INT_MAX));
        self::assertNotSame([], $this->user->complete('Events | ', 100)->items);
    }

    public function testHidesTablesWithoutARuleAndHiddenColumns(): void
    {
        self::assertSame('unknown_table', $this->user->check('Secrets')[0]->code);
        self::assertSame('unknown_column', $this->user->check('Events | project tenant')[0]->code);
        self::assertSame(['Events'], array_map(static fn(CompletionItem $i): string => $i->label, $this->user->complete('', 0)->items));
        self::assertSame([], $this->kaycue->forUser([])->complete('', 0)->items);
    }

    /** @return iterable<string, array{mixed}> */
    public static function wrongRules(): iterable
    {
        yield 'null' => [null];
        yield 'true' => [true];
        yield 'a string' => ['allRows'];
        yield 'an object' => [(object) ['allRows' => true]];
        yield 'empty' => [[]];
        yield 'a list' => [['allRows']];
        yield 'where is null' => [['where' => null]];
        yield 'where is false' => [['where' => false]];
        yield 'where is a string' => [['where' => 'tenant']];
        yield 'where is empty' => [['where' => []]];
        yield 'where is a list' => [['where' => [42]]];
        yield 'where is an object' => [['where' => (object) ['tenant' => 42]]];
        yield 'a null value' => [['where' => ['tenant' => null]]];
        yield 'a null in a list' => [['where' => ['tenant' => [1, null]]]];
        yield 'a nested list' => [['where' => ['tenant' => [[1]]]]];
        yield 'NAN' => [['where' => ['v' => NAN]]];
        yield 'INF' => [['where' => ['v' => [INF]]]];
        yield 'a string for a long column' => [['where' => ['tenant' => '42']]];
        yield 'a bool for a long column' => [['where' => ['tenant' => true]]];
        yield 'an int for a bool column' => [['where' => ['ok' => 1]]];
        yield 'an int that a real cannot hold' => [['where' => ['v' => 2 ** 53 + 1]]];
        yield 'a fraction for a long column' => [['where' => ['tenant' => 1.5]]];
        yield 'an integer that overflowed to a float' => [['where' => ['tenant' => PHP_INT_MAX + 1]]];
        yield 'a map' => [['where' => ['tenant' => ['equals' => 42]]]];
        yield 'an array with a gap' => [['where' => ['tenant' => [0 => 1, 2 => 3]]]];
        yield 'an enum' => [['where' => ['name' => Level::Error]]];
        yield 'a date' => [['where' => ['ts' => new \DateTimeImmutable()]]];
        yield 'a Stringable' => [['where' => ['name' => new \Exception()]]];
        yield 'an unknown column' => [['where' => ['typo' => 42]]];
        yield 'invalid UTF-8' => [['where' => ['name' => "caf\xE9"]]];
        yield 'a misspelled option' => [['wehre' => ['tenant' => 42], 'allRows' => true]];
        yield 'an extra list item' => [['allRows' => true, 0 => 'x']];
        yield 'where and allRows' => [['where' => ['tenant' => 42], 'allRows' => true]];
        yield 'where and allRows false' => [['where' => ['tenant' => 42], 'allRows' => false]];
        yield 'where is null and allRows' => [['where' => null, 'allRows' => true]];
        yield 'allRows is false' => [['allRows' => false]];
        yield 'allRows is null' => [['allRows' => null]];
        yield 'allRows is 1' => [['allRows' => 1]];
        yield 'allRows is a string' => [['allRows' => 'true']];
        yield 'allRows is an array' => [['allRows' => [true]]];
        yield 'hide an unknown column' => [['allRows' => true, 'hide' => ['typo']]];
        yield 'hide is a string' => [['allRows' => true, 'hide' => 'tenant']];
        yield 'hide is null' => [['allRows' => true, 'hide' => null]];
        yield 'hide is a map' => [['allRows' => true, 'hide' => ['tenant' => true]]];
        yield 'hide has a gap' => [['allRows' => true, 'hide' => [1 => 'tenant']]];
        yield 'hide has a null' => [['allRows' => true, 'hide' => ['tenant', null]]];
        yield 'hide has an int' => [['allRows' => true, 'hide' => [0]]];
    }

    #[DataProvider('wrongRules')]
    public function testAMistakeInAnAccessRuleNeverAllowsMoreRows(mixed $rule): void
    {
        $this->assertRejected(fn() => $this->kaycue->forUser(['Events' => $rule]));
    }

    public function testRejectsRulesForUnknownTables(): void
    {
        $this->assertRejected(fn() => $this->kaycue->forUser(['Typo' => ['allRows' => true]]));
        // The rule itself, without a table name.
        $this->assertRejected(fn() => $this->kaycue->forUser(['allRows' => true]));
        $this->assertRejected(fn() => $this->kaycue->forUser([['allRows' => true]]));
        $this->expectException(\Error::class);
        $this->kaycue->forUser(tables: self::ACCESS, maxRow: 1);
    }

    public function testChangingTheOptionsLaterDoesNotChangeTheAccess(): void
    {
        $tenant = 42;
        $list = [1, 2];
        $hidden = 'tenant';
        $rule = ['where' => ['tenant' => &$tenant, 'id' => &$list], 'hide' => [&$hidden]];
        $tables = ['Events' => &$rule];
        $user = $this->kaycue->forUser($tables);
        // A copy of an array still shares the references inside it.
        $tenant = 7;
        $list[] = 3;
        $hidden = 'name';
        $rule = ['allRows' => true];
        self::assertSame([42, 1, 2], $user->compile('Events', 'postgres')->params);
        self::assertCount(1, $user->check('Events | project tenant'));
    }

    public function testRowFiltersAcceptListsAndConvertNumbers(): void
    {
        $params = fn(array $where): array => $this->kaycue->forUser(['Events' => ['where' => $where]])->compile('Events', 'postgres')->params;
        self::assertSame([3.0], $params(['v' => 3]));
        self::assertSame([1, 2, 3.0, true, 'a'], $params(['tenant' => [1, 2.0], 'v' => 3.0, 'ok' => true, 'name' => 'a']));
        self::assertSame([false, '', '0', 0], $params(['ok' => false, 'name' => ['', '0'], 'tenant' => 0]));
        self::assertSame([], $params(['tenant' => []]));
    }

    public function testAcceptsNamesThatPhpTurnsIntoIntegers(): void
    {
        $kaycue = new KayCue(['123' => ['columns' => ['0' => 'long', '456' => 'string', 'a' => 'long']]]);
        $user = $kaycue->forUser(['123' => ['where' => ['456' => 'x', '0' => 1], 'hide' => ['456']]]);
        $out = $user->compile("['123']", 'postgres');
        self::assertStringContainsString('FROM "123"', $out->sql);
        self::assertSame(['x', 1], $out->params);
        self::assertEquals([new Column('0', 'long'), new Column('a', 'long')], $out->columns);
    }

    /** @return iterable<string, array{mixed}> */
    public static function wrongTables(): iterable
    {
        yield 'null' => [null];
        yield 'no columns' => [[]];
        yield 'empty columns' => [['columns' => []]];
        yield 'columns as a list' => [['columns' => ['a', 'b']]];
        yield 'an unknown type' => [['columns' => ['a' => 'integer']]];
        yield 'a type that is not a string' => [['columns' => ['a' => null]]];
        yield 'a column as a list' => [['columns' => ['a' => ['datetime', 'seconds']]]];
        yield 'a column without a type' => [['columns' => ['a' => ['unit' => 'seconds']]]];
        yield 'a misspelled unit option' => [['columns' => ['a' => ['type' => 'datetime', 'units' => 'seconds']]]];
        yield 'a null unit' => [['columns' => ['a' => ['type' => 'datetime', 'unit' => null]]]];
        yield 'a number as a unit' => [['columns' => ['a' => ['type' => 'datetime', 'unit' => 1000]]]];
        yield 'an unknown unit' => [['columns' => ['a' => ['type' => 'datetime', 'unit' => 's']]]];
        yield 'a null storage' => [['columns' => ['a' => ['type' => 'bool', 'storage' => null]]]];
        yield 'an unknown storage' => [['columns' => ['a' => ['type' => 'bool', 'storage' => 'Text']]]];
        yield 'text storage for a long' => [['columns' => ['a' => ['type' => 'long', 'storage' => 'text']]]];
        yield 'a null key' => [['columns' => ['a' => 'long'], 'key' => null]];
        yield 'a key as a list' => [['columns' => ['a' => 'long'], 'key' => ['a']]];
        yield 'an unknown key' => [['columns' => ['a' => 'long'], 'key' => 'b']];
        yield 'a null column source' => [['columns' => ['a' => ['type' => 'long', 'source' => null]]]];
        yield 'a column source as a list' => [['columns' => ['a' => ['type' => 'long', 'source' => ['b']]]]];
        yield 'an empty column source' => [['columns' => ['a' => ['type' => 'long', 'source' => '']]]];
        yield 'null paths' => [['columns' => ['a' => ['type' => 'dynamic', 'paths' => null]]]];
        yield 'paths as a list' => [['columns' => ['a' => ['type' => 'dynamic', 'paths' => [['b', 'long']]]]]];
        yield 'a path with an unknown type' => [['columns' => ['a' => ['type' => 'dynamic', 'paths' => ['b' => 'int']]]]];
        yield 'an invalid path' => [['columns' => ['a' => ['type' => 'dynamic', 'paths' => ['b c' => 'long']]]]];
        yield 'a path in a long' => [['columns' => ['a' => ['type' => 'long', 'paths' => ['b' => 'long']]]]];
        yield 'a repeated column source' => [['columns' => ['a' => ['type' => 'long', 'source' => 'b'], 'b' => 'long']]];
        yield 'a timespan without a unit' => [['columns' => ['a' => ['type' => 'timespan']]]];
        yield 'a misspelled option' => [['columns' => ['a' => 'long'], 'sorce' => 't']];
        yield 'a source that is not a string' => [['columns' => ['a' => 'long'], 'source' => [1]]];
        yield 'a null source' => [['columns' => ['a' => 'long'], 'source' => null]];
        yield 'an empty source' => [['columns' => ['a' => 'long'], 'source' => []]];
        yield 'invalid UTF-8' => [['columns' => ["\xFF" => 'long']]];
    }

    #[DataProvider('wrongTables')]
    public function testRejectsAnInvalidSchema(mixed $table): void
    {
        $this->assertRejected(fn() => new KayCue(['T' => $table]));
    }

    public function testRejectsWrongArguments(): void
    {
        $this->assertRejected(fn() => $this->user->compile('Events', 'oracle'));
        $this->assertRejected(fn() => $this->kaycue->sessionSetup(''));
        foreach (['complete', 'hover'] as $method) {
            try {
                $this->user->{$method}('Events', -1);
                self::fail('The offset is negative.');
            } catch (\ValueError) {
            }
        }
        $this->expectException(\TypeError::class);
        $this->user->compile(null, 'postgres');
    }

    public function testInvalidUtf8KeepsAllOffsets(): void
    {
        // Single bytes, a surrogate, an overlong form, a code point that is too large, and a cut character.
        foreach (["\xFF", "\xE9", "\xED\xA0\x80", "\xC0\xAF", "\xF4\x90\x80\x80", "\xF0\x9F\x98", "é\x80😀\xE2\x82"] as $text) {
            $query = "Events | where name == '{$text}' and nope == 1";
            $diagnostics = $this->user->check($query);
            self::assertCount(1, $diagnostics);
            self::assertSame(strpos($query, 'nope'), $diagnostics[0]->span->start, bin2hex($text));
        }
        self::assertSame(["é\x1A😀\x1A\x1A"], array_slice($this->user->compile("Events | where name == 'é\x80😀\xE2\x82'", 'postgres')->params, 1));
        self::assertSame('syntax', $this->user->check("Events \xFF")[0]->code);
    }

    public function testConvertsOffsetsForEditors(): void
    {
        $offsets = new Utf16Offsets('aé😀b');
        $pairs = [[0, 0], [1, 1], [3, 2], [7, 4], [8, 5], [10, 7]];
        foreach ([...$pairs, ...array_reverse($pairs)] as [$byte, $utf16]) {
            self::assertSame($utf16, $offsets->toUtf16($byte));
            self::assertSame($byte, $offsets->toByte($utf16));
        }
        // Inside a character.
        self::assertSame([1, 2, 2], [$offsets->toUtf16(2), $offsets->toUtf16(4), $offsets->toUtf16(6)]);
        self::assertSame(3, $offsets->toByte(3));
        self::assertSame(3, (new Utf16Offsets('aé😀'))->toByte(3));
        $this->expectException(\ValueError::class);
        $offsets->toByte(-1);
    }

    public function testReadsDatetimesAndTimespansThatAreStoredAsIntegers(): void
    {
        $kaycue = new KayCue(['Calls' => ['columns' => [
            'id' => ['type' => 'long'],
            'ts' => ['type' => 'datetime', 'unit' => 'milliseconds'],
            'd' => ['type' => 'timespan', 'unit' => 'seconds'],
        ]]]);
        $query = $kaycue->forUser(['Calls' => ['allRows' => true]])
            ->compile('Calls | where ts > datetime(2024-01-01) and d > 1m', 'sqlite');
        self::assertSame([1704067200000, 60], $query->params);
        self::assertEquals([new Column('id', 'long'), new Column('ts', 'datetime'), new Column('d', 'timespan')], $query->columns);
    }

    public function testReadsBooleansThatAreStoredAsTextAndCarriesTheKey(): void
    {
        $columns = ['id' => 'long', 'failed' => ['type' => 'bool', 'storage' => 'text']];
        $kaycue = new KayCue(['Runs' => ['columns' => $columns, 'key' => 'id']]);
        $user = $kaycue->forUser(['Runs' => ['where' => ['failed' => true]]]);
        $query = $user->compile('Runs | project failed', 'sqlite');
        self::assertSame(['true'], $query->params);
        self::assertEquals([new Column('failed', 'bool')], $query->columns);
        self::assertEquals(new Column('kaycue_key', 'long'), $query->key);
        self::assertNull($user->compile('Runs | count', 'sqlite')->key);
        $this->expectException(ConfigException::class);
        $kaycue->forUser(['Runs' => ['allRows' => true, 'hide' => ['id']]]);
    }

    public function testSuggestsTheKnownPathsOfADynamicColumn(): void
    {
        $paths = ['command' => 'string', 'exit.code' => 'long', "['file-path']" => 'string'];
        $user = (new KayCue(['Docs' => ['columns' => ['input' => ['type' => 'dynamic', 'paths' => $paths]]]]))
            ->forUser(['Docs' => ['allRows' => true]]);
        $items = array_map(static fn($i): array => [$i->insertText, $i->detail], $user->complete('Docs | where input.', 19)->items);
        self::assertSame([['command', 'string'], ['exit', 'dynamic'], ["['file-path']", 'string']], $items);
        self::assertSame('code: long', $user->hover('Docs | where input.exit.code', 25)?->title);
    }

    public function testColumnsCanHaveAnotherNameInTheDatabase(): void
    {
        $kaycue = new KayCue(['Calls' => ['columns' => [
            'level' => ['type' => 'string', 'source' => 'severity'],
            'ts' => ['type' => 'datetime', 'unit' => 'seconds', 'source' => 'created'],
        ]]]);
        $query = $kaycue->forUser(['Calls' => ['where' => ['level' => 'error']]])
            ->compile('Calls | where ts > datetime(2024-01-01)', 'postgres');
        self::assertEquals([new Column('level', 'string'), new Column('ts', 'datetime')], $query->columns);
        self::assertMatchesRegularExpression('/t\."severity".*t\."created"/', $query->sql);
        $this->expectException(ConfigException::class);
        $kaycue->forUser(['Calls' => ['where' => ['severity' => 'error']]]);
    }

    public function testSurvivesUnusualTextAndKeepsSchemasSeparate(): void
    {
        self::assertNotSame([], $this->user->check(str_repeat('(', 60_000)));
        self::assertSame('limit_exceeded', $this->user->check('Events | where ' . str_repeat('(', 60_000))[0]->code);
        self::assertSame('limit_exceeded', $this->user->check(str_repeat('é', 1_000_000))[0]->code);
        self::assertNotSame([], $this->user->check("\0Events"));
        $other = new KayCue(['Other' => ['columns' => ['a' => 'long']]]);
        self::assertSame([], $other->forUser(['Other' => ['allRows' => true]])->check('Other'));
        self::assertSame([], $this->user->check('Events'));
    }

    public function testUsersOfOneObjectDoNotAffectEachOther(): void
    {
        $users = [];
        for ($tenant = 0; $tenant < 50; $tenant++) {
            $users[$tenant] = $this->kaycue->forUser(['Events' => ['where' => ['tenant' => $tenant]]]);
        }
        for ($i = 0; $i < 1000; $i++) {
            $tenant = random_int(0, 49);
            self::assertSame([$tenant], $users[$tenant]->compile('Events', 'postgres')->params);
        }
    }

    public function testWorksInFibersAndSignalHandlers(): void
    {
        $fiber = new \Fiber(fn(): array => $this->user->compile('Events', 'postgres')->params);
        $fiber->start();
        self::assertSame([42], $fiber->getReturn());

        if (!function_exists('pcntl_signal') || !function_exists('posix_kill')) {
            self::markTestSkipped('This part needs the pcntl extension.');
        }
        // A signal handler can run between any two steps of another call.
        $other = $this->kaycue->forUser(['Events' => ['where' => ['tenant' => 7]]]);
        $nested = 0;
        pcntl_async_signals(true);
        pcntl_signal(SIGUSR1, static function () use ($other, &$nested): void {
            self::assertSame([7], $other->compile('Events', 'postgres')->params);
            $nested++;
        });
        $sender = proc_open([PHP_BINARY, '-r', 'for ($i = 0; $i < 300; $i++) { posix_kill((int) $argv[1], SIGUSR1); usleep(1000); }', (string) getmypid()], [], $pipes);
        assert($sender !== false);
        try {
            do {
                self::assertSame([42], $this->user->compile('Events', 'postgres')->params);
            } while (proc_get_status($sender)['running']);
        } finally {
            proc_close($sender);
            pcntl_signal(SIGUSR1, SIG_DFL);
            pcntl_async_signals(false);
        }
        self::assertGreaterThan(10, $nested);
    }

    /** @return iterable<string, array{string, string}> */
    public static function brokenModules(): iterable
    {
        // (func (export "kaycue_call") (result i32) unreachable)
        yield 'a trap' => ['unreachable', 'AGFzbQEAAAABCgJgAX8Bf2AAAX8DBAMAAQEFAwEAAQc7BAZtZW1vcnkCAA5rYXljdWVfcmVzZXJ2ZQAAC2theWN1ZV9jYWxsAAEPa2F5Y3VlX3Jlc3BvbnNlAAIKDwMEAEEACwMAAAsEAEEACw=='];
        // kaycue_response returns the address 4294967292.
        yield 'a wrong address' => ['outside of its memory', 'AGFzbQEAAAABCgJgAX8Bf2AAAX8DBAMAAQEFAwEAAQc7BAZtZW1vcnkCAA5rYXljdWVfcmVzZXJ2ZQAAC2theWN1ZV9jYWxsAAEPa2F5Y3VlX3Jlc3BvbnNlAAIKEAMEAEEACwQAQQgLBABBfAs='];
    }

    #[DataProvider('brokenModules')]
    public function testStartsANewInstanceAfterAFailure(string $message, string $wasm): void
    {
        $core = (new \ReflectionProperty(KayCue::class, 'core'))->getValue($this->kaycue);
        $file = tempnam(sys_get_temp_dir(), 'kaycue');
        try {
            file_put_contents($file, base64_decode($wasm, true));
            $broken = new Instance(new Module(new Wasmtime(null), $file));
        } finally {
            unlink($file);
        }
        (new \ReflectionProperty(Core::class, 'instance'))->setValue($core, $broken);
        try {
            $this->user->compile('Events', 'postgres');
            self::fail('The instance is broken.');
        } catch (\RuntimeException $error) {
            self::assertStringContainsString($message, $error->getMessage());
        }
        // The schema and the row filter still apply.
        self::assertSame([42], $this->user->compile('Events', 'postgres')->params);
    }

    public function testDoesNotLeakMemory(): void
    {
        $resident = static function (): int {
            gc_collect_cycles();
            return (int) explode(' ', (string) file_get_contents('/proc/self/statm'))[1] * 4096;
        };
        if (!is_readable('/proc/self/statm')) {
            self::markTestSkipped('This test reads the memory use from /proc.');
        }
        $core = (new \ReflectionProperty(KayCue::class, 'core'))->getValue($this->kaycue);
        $instance = new \ReflectionProperty(Core::class, 'instance');
        $wasmtime = new Wasmtime(null);
        $file = tempnam(sys_get_temp_dir(), 'kaycue');
        file_put_contents($file, base64_decode(self::brokenModulesList()[0], true));
        $trap = new Module($wasmtime, $file);
        unlink($file);

        $work = function (int $count) use ($core, $instance, $trap): void {
            for ($i = 0; $i < $count; $i++) {
                $this->user->compile('Events', 'postgres');
                new KayCue(['T' => ['columns' => ['a' => 'long']]]);
                $instance->setValue($core, new Instance($trap));
                try {
                    $this->user->compile('Events', 'postgres');
                } catch (\RuntimeException) {
                }
            }
        };
        $work(300);
        $before = $resident();
        $work(3000);
        // A leaked instance is more than 100 KB, and a leaked trap or schema about 100 bytes or more.
        self::assertLessThan(200_000, $resident() - $before);
    }

    /** @return list<string> */
    private static function brokenModulesList(): array
    {
        return array_column(iterator_to_array(self::brokenModules(), false), 1);
    }

    public function testWorksWhileTheScriptEnds(): void
    {
        $script = <<<'PHP'
            require $argv[1];
            // This destructor runs after KayCue's own ones, because the object is newer and in a cycle.
            $kaycue = new KayCue\KayCue(['T' => ['columns' => ['a' => 'long']]]);
            $user = $kaycue->forUser(['T' => ['where' => ['a' => 5]]]);
            $late = new class ($user) {
                public function __construct(private KayCue\UserQueries $user) {}
                public function __destruct() { echo json_encode($this->user->compile('T', 'postgres')->params); }
            };
            $late->self = $late;
            exit;
            PHP;
        $process = proc_open([PHP_BINARY, '-d', 'error_reporting=0', '-r', $script, dirname(__DIR__) . '/vendor/autoload.php'], [1 => ['pipe', 'w']], $pipes);
        assert($process !== false && is_resource($pipes[1]));
        self::assertSame('[5]', stream_get_contents($pipes[1]));
        self::assertSame(0, proc_close($process));
    }

    public function testCannotBeCloned(): void
    {
        $core = (new \ReflectionProperty(KayCue::class, 'core'))->getValue($this->kaycue);
        assert($core instanceof Core);
        $this->expectException(\Error::class);
        clone $core;
    }

    public function testProvidesTheSessionSetupStatements(): void
    {
        self::assertSame("SET TIME ZONE 'UTC'", $this->kaycue->sessionSetup('postgres'));
        self::assertSame("SET time_zone = '+00:00'", $this->kaycue->sessionSetup('mysql'));
    }

    /** @param \Closure(): mixed $action */
    private function assertRejected(\Closure $action): void
    {
        try {
            $action();
        } catch (ConfigException $error) {
            self::assertNotSame('', $error->getMessage());
            return;
        }
        self::fail('KayCue accepted this.');
    }
}

enum Level: string
{
    case Error = 'error';
}
