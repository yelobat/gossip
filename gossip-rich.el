;;; gossip-rich.el --- Messages that read well, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; Bold, italics, code, lists, headings and links in what people and agents
;; write.  Anything else, and a mark without its other half, stays as it was
;; written.  Marks are hidden, not removed: what is copied is the original.
;; `gossipd/tui/src/rich.rs' does the same: keep the two alike.
;;
;;; Code:

(require 'button)
(require 'cl-lib)
(require 'subr-x)
(autoload 'browse-url "browse-url")

(defface gossip-code-face '((t :inherit (font-lock-constant-face fixed-pitch)))
  "Face for code in messages." :group 'gossip)

(defconst gossip-rich--longest-url 2048 "How long an address can be.")

(defun gossip-rich--url ()
  "The address at point, and what follows it without a space; or nil."
  (when (looking-at "https?://")
    ;; No further than an address can be, or many of them would take too long.
    (let ((start (point)) (most (min (point-max) (+ (point) gossip-rich--longest-url))))
      (save-excursion
        (skip-chars-forward "^][ \t\n<>\"`|\u00a0\u1680\u2000-\u200a\u202f\u205f\u3000" most)
        (when (or (< (point) most) (= most (point-max)))
          (buffer-substring-no-properties start (point)))))))

(defun gossip-rich--hide (start end)
  "Keep what is between START and END, but don't show it."
  (put-text-property start end 'invisible t))

(defun gossip-rich--host (url)
  "Whom URL goes to, whatever it says: what a browser would make of it.
Nil if that isn't plain to see."
  (when (string-match "\\`https?://\\([^/?#\\]*\\)" url)
    (let ((host (car (last (split-string (match-string 1 url) "@")))))
      (and (string-match-p "\\`[][A-Za-z0-9._:-]+\\'" host)
           (string-match-p "[A-Za-z0-9]" host)
           host))))

(defun gossip-rich--names-p (text host)
  "Whether TEXT itself says that it goes to HOST."
  (let ((rest (replace-regexp-in-string "\\`https?://" "" text)))
    (and (string-prefix-p host rest t)
         (or (= (length rest) (length host))
             (memq (aref rest (length host)) '(?/ ?? ?#))))))

(defun gossip-rich--link (start end url)
  "Let what is between START and END open URL."
  (make-text-button start end 'face 'link 'follow-link t 'help-echo url 'gossip-copy url
                    'action (lambda (_) (browse-url url))))

(defun gossip-rich--named-link (end)
  "Format the [text](address) at point, which ends before END.
Return nil, and stay, if there is none."
  (let ((start (point)) text at url last)
    (forward-char 1)
    (skip-chars-forward "^][\n" end)
    (setq text (buffer-substring-no-properties (1+ start) (point)) at (+ (point) 2))
    (when (and (looking-at-p "](") (<= at end) (not (string-blank-p text))
               (progn (goto-char at) (setq url (gossip-rich--url))))
      (let ((deep 0) (stop (+ at (length url))))
        (while (and (not last) (< (point) stop))
          (pcase (char-after)
            (?\( (cl-incf deep))
            (?\) (if (zerop deep) (setq last (point)) (cl-decf deep))))
          (forward-char 1))))
    (if-let* ((last)
              (url (buffer-substring-no-properties at last))
              (host (gossip-rich--host url)))
        (progn
          (gossip-rich--hide start (1+ start))
          (gossip-rich--link (1+ start) (- at 2) url)
          (if (gossip-rich--names-p text host)
              (gossip-rich--hide (- at 2) (1+ last))
            (put-text-property (- at 2) (1+ last) 'display (propertize (format " (%s)" host) 'face 'shadow)))
          (goto-char (1+ last)))
      (goto-char start)
      nil)))

(defun gossip-rich--bare-link ()
  "Format the address at point.  Return nil, and stay, if there is none."
  (let ((start (point)))
    (when-let* ((url (gossip-rich--url)))
      (let* ((extra (- (cl-count ?\) url) (cl-count ?\( url))) (n (length url)))
        ;; What ends the sentence is not part of it.
        (while (and (> n 0)
                    (or (memq (aref url (1- n)) '(?. ?, ?\; ?: ?! ?? ?' ?* ?_))
                        (and (eq (aref url (1- n)) ?\)) (> extra 0) (cl-decf extra))))
          (cl-decf n))
        (setq url (substring url 0 n))
        (when-let* ((host (gossip-rich--host url)) (end (+ start n)))
          (gossip-rich--link start end url)
          (unless (gossip-rich--names-p url host)
            (put-text-property (1- end) end 'display
                               (concat (propertize (substring url -1) 'face 'link)
                                       (propertize (format " (%s)" host) 'face 'shadow))))
          (goto-char end))))))

(defun gossip-rich--word-p (char)
  "Whether CHAR, or nil, belongs to a word."
  (and char (string-match-p "[[:alnum:]]" (char-to-string char))))

(defun gossip-rich--space-p (char)
  "Whether CHAR is a space or nil."
  (memq char '(nil ?\s ?\t ?\n #xa0 #x3000)))

(defun gossip-rich--inline (end)
  "Format from point to END, which are on one line.
This takes as long as the line is, whatever is in it: a search that found
nothing is not made again."
  (let ((case-fold-search nil) (alone nil) (marks nil))
    (while (re-search-forward "[`*_[]\\|https?://" end t)
      (goto-char (match-beginning 0))
      (let ((start (point)) (char (char-after)))
        (pcase char
          (?\` (let ((run (skip-chars-forward "`" end)) (from (point)) found)
                 (while (and (<= run 2) (not found) (not (memq run alone)))
                   (cond ((not (re-search-forward "`+" end t)) (push run alone))
                         ((= run (- (match-end 0) (match-beginning 0))) (setq found (match-beginning 0)))))
                 (if (or (null found) (string-blank-p (buffer-substring from found)))
                     (goto-char from)
                   (let ((first (progn (goto-char from) (skip-chars-forward " \t") (point)))
                         (last (progn (goto-char found) (skip-chars-backward " \t") (point))))
                     (gossip-rich--hide start first)
                     (put-text-property first last 'face 'gossip-code-face)
                     (gossip-rich--hide last (+ found run))
                     (goto-char (+ found run))))))
          ((or ?* ?_)
           (let* ((run (skip-chars-forward (string char) end))
                  (kind (if (eq char ?*) (and (<= run 3) (1- run))
                          ;; Two are part of a name more often: __init__
                          (and (= run 1) 3)))
                  (before (char-before start)) (after (and (< (point) end) (char-after)))
                  ;; Not in src/*.rs, 2*3 or some_name.
                  (opens (not (or (gossip-rich--space-p after) (gossip-rich--word-p before)
                                  (memq after '(?, ?\; ?: ?! ?? ?\) ?\] ?} ?/)) (and (= run 1) (eq after ?.)))))
                  (closes (not (or (gossip-rich--space-p before) (gossip-rich--word-p after)))))
             (when (and kind (or opens closes))
               (push (list start (point) kind opens closes) marks))))
          (?\[ (or (gossip-rich--named-link end) (forward-char 1)))
          (_ (or (and (not (gossip-rich--word-p (char-before))) (gossip-rich--bare-link)) (forward-char 1))))))
    ;; Which marks have another half.
    (let ((open (make-vector 4 nil)))
      (pcase-dolist (`(,start ,stop ,kind ,opens ,closes) (nreverse marks))
        (let ((from (aref open kind)))
          (cond ((and from closes)
                 (gossip-rich--hide (car from) (cdr from))
                 (gossip-rich--hide start stop)
                 (dolist (face (nth kind '((italic) (bold) (bold italic) (italic))))
                   (add-face-text-property (cdr from) start face))
                 (aset open kind nil))
                ((and opens (not from)) (aset open kind (cons start stop)))))))))

(defun gossip-rich--line ()
  "Format the line at point."
  (let ((start (point)) (end (line-end-position)))
    (cond
     ((looking-at "#\\{1,6\\} +[^ \n]")
      (gossip-rich--hide start (1- (match-end 0)))
      (add-face-text-property start end 'bold)
      (goto-char (1- (match-end 0))))
     ((looking-at " *\\(?:\\([-*+]\\)\\|[0-9]\\{1,3\\}[.)]\\) +[^ \n]")
      (when (match-beginning 1)
        (put-text-property (match-beginning 1) (match-end 1) 'display "•"))
      (put-text-property start end 'wrap-prefix (make-string (+ 2 (min 13 (- (match-end 0) 1 start))) ?\s))
      (goto-char (1- (match-end 0)))))
    (gossip-rich--inline end)
    (goto-char end)
    (forward-line 1)))

(defun gossip-rich--block (start code end stop)
  "Format the block from START to STOP, whose code is from CODE to END."
  (let ((deep (progn (goto-char start) (skip-chars-forward " ")))
        (bar (propertize "  │ " 'face 'shadow)) lines)
    ;; The name of a language needn't be seen.  Anything else there is
    ;; something that was said.
    (if (looking-at-p "```[ \t]*[A-Za-z0-9+#._-]\\{0,20\\}[ \t]*$")
        (gossip-rich--hide start code)
      (goto-char start)
      (gossip-rich--line)
      (setq start code))
    (goto-char code)
    (while (<= (point) end)
      (let ((line (point)))
        (skip-chars-forward " " (min end (+ line deep)))
        (gossip-rich--hide line (point))
        (push (buffer-substring-no-properties (point) (min end (line-end-position))) lines)
        (forward-line 1)))
    (add-text-properties start end (list 'line-prefix bar 'wrap-prefix bar))
    (put-text-property code end 'gossip-copy (string-join (nreverse lines) "\n"))
    (add-face-text-property code end 'gossip-code-face)
    (gossip-rich--hide end stop)
    (goto-char stop)
    (forward-line 1)))

(defun gossip-rich (body)
  "The message BODY with its marks shown as what they mean."
  (with-temp-buffer
    (insert body)
    (goto-char (point-min))
    (let ((closed t))
      (while (not (eobp))
        (let ((start (point)))
          (if (not (and closed (looking-at-p "[ \t]*```[^`\n]*$")))
              (gossip-rich--line)
            (forward-line 1)
            (let ((code (point)) (stop (re-search-forward "^[ \t]*```+[ \t]*$" nil t)))
              (cond ((null stop) (setq closed nil) (goto-char start))
                    ;; With nothing in between, both are as written.
                    ((= code (match-beginning 0)) (forward-line 1))
                    (t (gossip-rich--block start code (1- (match-beginning 0)) stop))))))))
    (buffer-string)))

(defun gossip-rich-plain (body)
  "The words of BODY without its marks, for where there is room for a line only."
  (let ((text (gossip-rich (if (> (length body) 500) (substring body 0 500) body))) (pos 0) words)
    (while (< pos (length text))
      (let ((next (or (next-property-change pos text) (length text)))
            (display (get-text-property pos 'display text)))
        (cond ((get-text-property pos 'invisible text))
              ((stringp display) (push display words))
              (t (push (substring text pos next) words)))
        (setq pos next)))
    (substring-no-properties (string-join (nreverse words)))))

(defun gossip-rich-copies (text)
  "What one may want to have elsewhere from TEXT, made by `gossip-rich'.
Those are blocks of code and addresses as they were written, the last first."
  (let ((pos 0) all)
    (while pos
      (when-let* ((what (get-text-property pos 'gossip-copy text)))
        (push what all))
      (setq pos (next-single-property-change pos 'gossip-copy text)))
    all))

(provide 'gossip-rich)
;;; gossip-rich.el ends here
