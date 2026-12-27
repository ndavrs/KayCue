# frozen_string_literal: true

module KayCue
  # Turns the application's options into messages for the core. The result shares nothing with the
  # options, and contains only plain hashes, arrays, strings, numbers, and Booleans.
  #
  # The checks use `Class === value`, because objects can override `is_a?`.
  module Wire
    module_function

    def tables(tables)
      entries(tables, "'tables'").map do |name, table|
        what = "The table '#{name}'"
        table = options(table, %w[source columns key], what)
        raise ConfigError, "#{what} needs 'columns'." unless table.key?("columns")

        source = table.fetch("source", name)
        source = [source] unless Array === source
        columns = entries(table["columns"], "#{what}: 'columns'")
        {
          name:,
          source: source.map { |part| name_text(part, "#{what}: 'source'") },
          columns: columns.map { |name, column| column(name, column, "#{what}: the column '#{name}'") },
          **(table.key?("key") ? { key: name_text(table["key"], "#{what}: 'key'") } : {}),
        }
      end
    end

    # A column is the name of its type, or a hash that can also have a unit, a storage, a source, and known
    # paths.
    def column(name, column, what)
      return [name, name_text(column, what)] unless Hash === column

      column = options(column, %w[type unit storage source paths], what)
      type = name_text(column.delete("type"), "#{what}: 'type'")
      return [name, type] if column.empty?

      [name, type, column.to_h { |option, value| [option, column_option(option, value, "#{what}: '#{option}'")] }]
    end

    def column_option(option, value, what)
      return name_text(value, what) unless option == "paths"

      entries(value, what).map { |path, type| [path, name_text(type, "#{what}: the type of '#{path}'")] }
    end

    def access(tables)
      entries(tables, "'tables'").map do |table, rule|
        what = "The access rule for '#{table}'"
        rule = options(rule, %w[where all_rows hide], what)
        hide = rule.fetch("hide", [])
        raise ConfigError, "#{what}: 'hide' must be an array of column names." unless Array === hide

        { table:, rows: rows(rule, what), hide: hide.map { |column| name_text(column, "#{what}: 'hide'") } }
      end
    end

    def rows(rule, what)
      return "all" if true.equal?(rule["all_rows"]) && !rule.key?("where")

      where = rule.key?("where") && !rule.key?("all_rows") ? entries(rule["where"], "#{what}: 'where'") : {}
      if where.empty?
        raise ConfigError, "#{what} needs either 'where' with at least one column, or 'all_rows: true'."
      end

      { where: where.map { |column, value| { column:, test: test(value, "#{what}: '#{column}'") } } }
    end

    def test(value, what)
      Array === value ? { in: value.map { |item| value(item, what) } } : { equals: value(value, what) }
    end

    def value(value, what)
      case value
      when true, false then return { bool: value }
      when String then return { string: text(value, what) }
      when Integer then return { bigInt: value.to_s }
      when Float then return { number: value } if value.finite?
      end
      # This includes nil, which often means that a user has no tenant.
      raise ConfigError, "#{what} must be true, false, an Integer, a finite Float, or a String, " \
                         "but it is #{described(value)}."
    end

    # Reads a hash with a known set of keys. Ignoring a misspelled option would be dangerous,
    # because `{ wehre: ... }` would silently remove a row filter.
    def options(hash, allowed, what)
      result = entries(hash, what)
      unknown = result.keys - allowed
      return result if unknown.empty?

      raise ConfigError, "#{what} has the unknown option '#{unknown.first}'. Use #{allowed.join(', ')}."
    end

    # Copies a hash, and turns its keys into strings. The copy has no default value.
    def entries(hash, what)
      raise ConfigError, "#{what} must be a Hash, but it is #{described(hash)}." unless Hash === hash

      hash.each_with_object({}) do |(key, value), result|
        key = name_text(key, "A key of #{what}")
        raise ConfigError, "#{what} has the key '#{key}' twice, as a String and as a Symbol." if result.key?(key)

        result[key] = value
      end
    end

    def name_text(value, what)
      case value
      when Symbol then text(value.name, what)
      when String then text(value, what)
      else raise ConfigError, "#{what} must be a String or a Symbol, but it is #{described(value)}."
      end
    end

    # Returns a plain copy in UTF-8.
    def text(string, what)
      text = String.new(string).encode(Encoding::UTF_8)
      return text if text.valid_encoding?

      raise ConfigError, "#{what} is not valid UTF-8 text."
    rescue EncodingError
      raise ConfigError, "#{what} must be UTF-8 text, but it is in #{string.encoding} and cannot be converted."
    end

    # Names the type and not the value, which could be long or private.
    def described(value)
      case value
      when nil then "nil"
      when Float then value.to_s
      else "of the type #{value.class}"
      end
    end
  end
  private_constant :Wire
end
