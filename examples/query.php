<?php

// Runs KQL queries against a real database. By default, this is SQLite in memory. To use another
// database, set DATABASE_URL to a sqlite:, postgres://, or mysql:// address.
// It creates the table kaycue_example, and removes it at the end.

declare(strict_types=1);

use KayCue\CompletionItem;
use KayCue\KayCue;
use KayCue\KqlException;

use function KayCue\Examples\openDatabase;

require __DIR__ . '/../vendor/autoload.php';
require __DIR__ . '/database.php';

// 1. Describe the tables.
$kaycue = new KayCue([
    'Events' => [
        'source' => 'kaycue_example',
        'columns' => ['tenant_id' => 'long', 'id' => 'long', 'level' => 'string', 'created_at' => 'datetime', 'duration' => 'real'],
    ],
]);
$database = openDatabase(getenv('DATABASE_URL') ?: 'sqlite::memory:', $kaycue);

// 2. Decide what the current user may read. A real application takes this from the login session.
$user = $kaycue->forUser(['Events' => ['where' => ['tenant_id' => 42], 'hide' => ['tenant_id']]], maxRows: 1000);

// 3. Translate and run what the user typed.
$runKql = static function (string $query) use ($user, $database): void {
    echo "\n> {$query}\n";
    try {
        foreach (($database->run)($user->compile($query, $database->dialect)) as $row) {
            echo '  ', json_encode($row, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES), "\n";
        }
    } catch (KqlException $error) {
        foreach ($error->diagnostics as $diagnostic) {
            $span = $diagnostic->span;
            echo '  ', str_repeat(' ', $span->start), str_repeat('^', max(1, $span->end - $span->start)), " {$diagnostic->message}\n";
        }
    }
};

$timestamp = ['postgres' => 'timestamptz', 'mysql' => 'datetime(6)', 'sqlite' => 'text'][$database->dialect];
echo "Using {$database->dialect}.\n";
($database->statement)("CREATE TABLE kaycue_example (tenant_id bigint, id bigint, level varchar(20), created_at {$timestamp}, duration double precision)");
try {
    ($database->statement)("INSERT INTO kaycue_example VALUES
        (42, 1, 'error', '2024-01-01 10:05:00', 1.5), (42, 2, 'info', '2024-01-01 10:40:00', 0.2),
        (42, 3, 'Error', '2024-01-01 11:10:00', 2.5), (7, 4, 'error', '2024-01-01 11:20:00', 9)");

    $runKql("Events | where level =~ 'error' | sort by duration");
    $runKql('Events | summarize count(), avg(duration) by hour = bin(created_at, 1h) | sort by hour asc');
    $runKql("Events | where levl == 'error'");
    $runKql('Events | where tenant_id == 7');

    // 4. Help the user type. An editor sends the text and the cursor position.
    $text = 'Events | where le';
    $items = $user->complete($text, strlen($text))->items;
    echo "\nSuggestions after \"{$text}\": ", implode(', ', array_map(static fn(CompletionItem $i): string => "{$i->label} ({$i->detail})", $items)), "\n";
} finally {
    ($database->statement)('DROP TABLE kaycue_example');
}
