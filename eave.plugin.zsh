_eave() {
  local -i i=2
  local subcommand end_of_options
  local -a repo_args git_words=(git)

  while (( i < CURRENT )); do
    case ${words[i]} in
      -Y|--yadm-(dir|data|repo|config|encrypt|archive|bootstrap))
        if (( i + 1 == CURRENT )); then
          _files
          return
        fi
        repo_args+=("${words[i]}" "${words[i+1]}")
        (( i += 2 ))
        continue
        ;;
      --)
        [[ $subcommand == add ]] && end_of_options=1
        ;;
      *)
        [[ -n $subcommand ]] || subcommand=${words[i]}
        ;;
    esac
    git_words+=("${words[i]}")
    (( i++ ))
  done

  if [[ $subcommand == add && ( -n $end_of_options || $PREFIX != -* ) ]]; then
    _files
    return
  fi

  if [[ -z $subcommand ]]; then
    if [[ $PREFIX == -* ]]; then
      compadd -- --help --version ${(f)"$(eave introspect switches)"}
    else
      local expl
      _wanted eave-commands expl 'Eave command' compadd -- ${(f)"$(eave introspect commands)"} completion man
    fi
    [[ $PREFIX == -* ]] && return
  fi

  case $subcommand in
    completion) compadd -- zsh; return ;;
    config) compadd -- ${(f)"$(eave introspect configs)"}; return ;;
    decrypt) compadd -- -l; return ;;
    list) compadd -- -a; return ;;
    upgrade) compadd -- -f; return ;;
    introspect) compadd -- commands configs repo switches; return ;;
    init|clone)
      if [[ ${words[CURRENT-1]} == -w ]]; then
        _files -/
        return
      fi
      if [[ $PREFIX == -* ]]; then
        compadd -- -f -w
        [[ $subcommand == clone ]] && compadd -- --bootstrap --no-bootstrap
      fi
      ;;
    alt|bootstrap|clean|encrypt|help|man|perms|version) return 1 ;;
  esac

  local -x GIT_DIR
  GIT_DIR=$(eave "${repo_args[@]}" introspect repo) || return
  local -i CURRENT=$(( ${#git_words} + 1 ))
  git_words+=("${(@)words[i,-1]}")
  local -a words=("${git_words[@]}")
  local service=git
  [[ $subcommand == gitconfig ]] && words[2]=config
  _git
}

compdef _eave eave
