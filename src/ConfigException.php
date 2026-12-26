<?php

declare(strict_types=1);

namespace KayCue;

/**
 * The application made a mistake in the schema, the access rules, or the installation. Log this,
 * and do not show it to users.
 */
final class ConfigException extends \LogicException {}
